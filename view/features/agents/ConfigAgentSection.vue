<template>
  <ConfigGroup title="Agent jobs" :description="description">
    <div class="field-grid" data-testid="config-agent">
      <h3 class="cfg-group-heading field--full">Context</h3>
      <div class="cfg-toggles">
        <ConfigToggleField
          label="Keep context files"
          v-model="contextEnabled"
          :is-global="isGlobal"
          description="Store a per-task context file so agents can resume earlier work."
          :options="toggleSelectOptions('agentContextEnabled')"
          :source-label="provenanceLabel(sourceFor('agent_context_enabled'))"
          :source-class="provenanceClass(sourceFor('agent_context_enabled'))"
        />
      </div>
      <div class="field">
        <label class="field-label" :for="`${uid}-extension`">Context file extension</label>
        <UiInput
          :id="`${uid}-extension`"
          v-model="contextExtension"
          maxlength="64"
          :placeholder="isGlobal ? '.context' : inheritPlaceholder(globalEffective?.agent_context_extension)"
          @blur="emit('validate', 'agent_context_extension')"
        />
        <p v-if="errors.agent_context_extension" class="field-error">{{ errors.agent_context_extension }}</p>
      </div>

      <h3 class="cfg-group-heading field--full">Instructions</h3>
      <div class="field">
        <label class="field-label" :for="`${uid}-instructions-mode`">
          <span>Source</span>
          <span
            v-if="sourceFor('agent_instructions')"
            :class="['provenance', provenanceClass(sourceFor('agent_instructions'))]"
          >
            {{ provenanceLabel(sourceFor('agent_instructions')) }}
          </span>
        </label>
        <UiSelect
          :id="`${uid}-instructions-mode`"
          v-model="instructionsMode"
          @change="emit('validate', 'agent_instructions')"
        >
          <option v-if="!isGlobal" value="inherit">Inherit global</option>
          <option value="builtin">Built-in instructions</option>
          <option value="inline">Custom text</option>
          <option value="file">Instructions file</option>
        </UiSelect>
      </div>
      <div v-if="instructionsMode === 'inline'" class="field field--full">
        <label class="field-label" :for="`${uid}-instructions-text`">Instructions text</label>
        <textarea
          :id="`${uid}-instructions-text`"
          v-model="instructions"
          class="input"
          rows="4"
          placeholder="Follow the project's checked-in development guidance."
          @blur="emit('validate', 'agent_instructions')"
        ></textarea>
      </div>
      <div v-else-if="instructionsMode === 'file'" class="field field--full">
        <label class="field-label" :for="`${uid}-instructions-file`">Instructions file</label>
        <UiInput
          :id="`${uid}-instructions-file`"
          v-model="instructionsFile"
          maxlength="512"
          placeholder="docs/agent-instructions.md"
          @blur="emit('validate', 'agent_instructions')"
        />
      </div>
      <p class="field-hint field--full">
        Prepended to every agent prompt. File paths may be absolute or relative to the tasks directory.
      </p>
      <p v-if="errors.agent_instructions" class="field-error field--full">{{ errors.agent_instructions }}</p>

      <h3 class="cfg-group-heading field--full">Logs</h3>
      <div class="field field--full">
        <label class="field-label" :for="`${uid}-logs`">Job logs folder</label>
        <UiInput
          :id="`${uid}-logs`"
          v-model="logsDir"
          maxlength="512"
          :placeholder="
            isGlobal
              ? '<tasks dir>/@agent-logs'
              : inheritPlaceholder(globalEffective?.agent_logs_dir || '<tasks dir>/@agent-logs')
          "
        />
        <p class="field-hint">
          Job events are written to &lt;folder&gt;/&lt;JOB_ID&gt;.jsonl so status and logs survive restarts. Leave empty
          for &lt;tasks dir&gt;/@agent-logs, or enter <code>off</code> to turn logging off.
        </p>
      </div>

      <h3 class="cfg-group-heading field--full">Worktrees</h3>
      <div class="cfg-toggles">
        <ConfigToggleField
          label="Run jobs in git worktrees"
          v-model="worktreeEnabled"
          :is-global="isGlobal"
          description="Give each agent job its own worktree and branch."
          :options="toggleSelectOptions('agentWorktreeEnabled')"
          :source-label="provenanceLabel(sourceFor('agent_worktree_enabled'))"
          :source-class="provenanceClass(sourceFor('agent_worktree_enabled'))"
        />
      </div>
      <div class="field">
        <label class="field-label" :for="`${uid}-prefix`">Branch prefix</label>
        <UiInput
          :id="`${uid}-prefix`"
          v-model="worktreeBranchPrefix"
          maxlength="100"
          :placeholder="isGlobal ? 'agent/' : inheritPlaceholder(globalWorktree?.branch_prefix)"
          @blur="emit('validate', 'agent_worktree_branch_prefix')"
        />
        <p v-if="errors.agent_worktree_branch_prefix" class="field-error">{{ errors.agent_worktree_branch_prefix }}</p>
      </div>
      <div class="field field--full">
        <label class="field-label" :for="`${uid}-worktree-dir`">Worktree folder</label>
        <UiInput
          :id="`${uid}-worktree-dir`"
          v-model="worktreeDir"
          maxlength="512"
          :placeholder="isGlobal ? 'Next to the repository' : inheritPlaceholder(globalWorktree?.dir)"
        />
        <p class="field-hint">Relative paths resolve from the repository's parent folder.</p>
      </div>

      <h3 class="cfg-group-heading field--full">Running jobs</h3>
      <div class="field">
        <label class="field-label" :for="`${uid}-max-jobs`">
          <span>Jobs at once</span>
          <span
            v-if="sourceFor('agent_worktree_max_parallel_jobs')"
            :class="['provenance', provenanceClass(sourceFor('agent_worktree_max_parallel_jobs'))]"
          >
            {{ provenanceLabel(sourceFor('agent_worktree_max_parallel_jobs')) }}
          </span>
        </label>
        <UiInput
          :id="`${uid}-max-jobs`"
          v-model="worktreeMaxParallelJobs"
          inputmode="numeric"
          maxlength="6"
          data-testid="config-agent-max-jobs"
          :placeholder="maxJobsPlaceholder"
          @blur="emit('validate', 'agent_worktree_max_parallel_jobs')"
        />
        <p class="field-hint">Further jobs wait in the queue. 0 pauses new jobs; leave empty for no limit.</p>
        <p v-if="errors.agent_worktree_max_parallel_jobs" class="field-error">
          {{ errors.agent_worktree_max_parallel_jobs }}
        </p>
      </div>

      <h3 class="cfg-group-heading field--full">Clean up worktrees</h3>
      <div class="cfg-toggles" data-testid="config-agent-cleanup">
        <ConfigToggleField
          label="When the task is done"
          v-model="worktreeCleanupOnDone"
          :is-global="isGlobal"
          description="Remove the worktree once the task is in a done state, or once a merge job has landed its work."
          :options="toggleSelectOptions('agentWorktreeCleanupOnDone')"
          :source-label="provenanceLabel(sourceFor('agent_worktree_cleanup_on_done'))"
          :source-class="provenanceClass(sourceFor('agent_worktree_cleanup_on_done'))"
        />
        <ConfigToggleField
          label="After a failed job"
          v-model="worktreeCleanupOnFailure"
          :is-global="isGlobal"
          description="Remove the worktree when a job fails."
          :options="toggleSelectOptions('agentWorktreeCleanupOnFailure')"
          :source-label="provenanceLabel(sourceFor('agent_worktree_cleanup_on_failure'))"
          :source-class="provenanceClass(sourceFor('agent_worktree_cleanup_on_failure'))"
        />
        <ConfigToggleField
          label="After a cancelled job"
          v-model="worktreeCleanupOnCancel"
          :is-global="isGlobal"
          description="Remove the worktree when a job is cancelled."
          :options="toggleSelectOptions('agentWorktreeCleanupOnCancel')"
          :source-label="provenanceLabel(sourceFor('agent_worktree_cleanup_on_cancel'))"
          :source-class="provenanceClass(sourceFor('agent_worktree_cleanup_on_cancel'))"
        />
        <ConfigToggleField
          label="Delete the branch too"
          v-model="worktreeCleanupDeleteBranches"
          :is-global="isGlobal"
          description="Also delete the job's branch when its worktree is removed."
          :options="toggleSelectOptions('agentWorktreeCleanupDeleteBranches')"
          :source-label="provenanceLabel(sourceFor('agent_worktree_cleanup_delete_branches'))"
          :source-class="provenanceClass(sourceFor('agent_worktree_cleanup_delete_branches'))"
        />
        <ConfigToggleField
          label="Ignore build output"
          v-model="worktreeCleanupIgnoredFiles"
          :is-global="isGlobal"
          description="Git-ignored files (build and test output) don't keep a worktree. Untracked and changed files always do."
          :options="toggleSelectOptions('agentWorktreeCleanupIgnoredFiles')"
          :source-label="provenanceLabel(sourceFor('agent_worktree_cleanup_ignored_files'))"
          :source-class="provenanceClass(sourceFor('agent_worktree_cleanup_ignored_files'))"
        />
      </div>
      <div class="field field--full" data-testid="config-agent-cleanup-paths">
        <label class="field-label">
          <span>Build output to delete when a job ends</span>
          <span
            v-if="sourceFor('agent_worktree_cleanup_paths')"
            :class="['provenance', provenanceClass(sourceFor('agent_worktree_cleanup_paths'))]"
          >
            {{ provenanceLabel(sourceFor('agent_worktree_cleanup_paths')) }}
          </span>
        </label>
        <ChipListField
          v-model="worktreeCleanupPaths"
          placeholder="target"
          add-label="Add path"
          composer-label="Path in the worktree"
          :empty-label="isGlobal ? 'Nothing is deleted' : 'Uses the global setting'"
        />
        <p class="field-hint">
          Paths inside the worktree, deleted when a job ends and no other job runs in it. Only paths git ignores are
          deleted; the worktree stays.
        </p>
      </div>
    </div>
  </ConfigGroup>

  <ConfigQueueLimits
    v-if="isGlobal"
    :form="form"
    :active="active"
    :errors="errors"
    :global-effective="globalEffective"
    :source-for="sourceFor"
    :provenance-label="provenanceLabel"
    :provenance-class="provenanceClass"
    @validate="emit('validate', $event)"
  />
</template>

<script setup lang="ts">
import { computed, toRefs, useId } from 'vue'
import type { ConfigSectionProps } from '../registry'
import ChipListField from '../../components/ChipListField.vue'
import ConfigGroup from '../../components/ConfigGroup.vue'
import ConfigToggleField from '../../components/ConfigToggleField.vue'
import UiInput from '../../components/UiInput.vue'
import UiSelect from '../../components/UiSelect.vue'
import ConfigQueueLimits from './ConfigQueueLimits.vue'

const {
  form,
  active,
  isGlobal,
  errors,
  globalEffective,
  sourceFor,
  toggleSelectOptions,
  provenanceLabel,
  provenanceClass,
} = defineProps<ConfigSectionProps>()

const {
  agentContextEnabled: contextEnabled,
  agentContextExtension: contextExtension,
  agentLogsDir: logsDir,
  agentInstructionsMode: instructionsMode,
  agentInstructions: instructions,
  agentInstructionsFile: instructionsFile,
  agentWorktreeEnabled: worktreeEnabled,
  agentWorktreeDir: worktreeDir,
  agentWorktreeBranchPrefix: worktreeBranchPrefix,
  agentWorktreeMaxParallelJobs: worktreeMaxParallelJobs,
  agentWorktreeCleanupOnDone: worktreeCleanupOnDone,
  agentWorktreeCleanupOnFailure: worktreeCleanupOnFailure,
  agentWorktreeCleanupOnCancel: worktreeCleanupOnCancel,
  agentWorktreeCleanupDeleteBranches: worktreeCleanupDeleteBranches,
  agentWorktreeCleanupIgnoredFiles: worktreeCleanupIgnoredFiles,
  agentWorktreeCleanupPaths: worktreeCleanupPaths,
} = toRefs(form)

const description = computed(() =>
  isGlobal
    ? 'Defaults for agent jobs started from LoTaR.'
    : 'Override agent job settings for this project. Blank values and Inherit use the global settings.',
)
const globalWorktree = computed(() => globalEffective?.agent_worktree)

const emit = defineEmits<{ (e: 'validate', field: string): void }>()

const uid = useId()

const maxJobsPlaceholder = computed(() => {
  if (isGlobal) return 'No limit'
  return `Inherit global (${globalWorktree.value?.max_parallel_jobs ?? 'no limit'})`
})

function inheritPlaceholder(value: string | null | undefined) {
  return value ? `Inherit global (${value})` : 'Inherit global'
}
</script>
