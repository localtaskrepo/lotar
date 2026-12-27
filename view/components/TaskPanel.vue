<template>
  <Teleport to="body">
    <Transition name="task-panel" appear>
      <div
        v-if="open"
        ref="overlayRef"
        class="task-panel__overlay"
        :class="{ 'task-panel__overlay--large': largeView }"
        @click.self="requestClose()"
      >
        <section
          ref="panelRef"
          class="task-panel"
          role="dialog"
          aria-modal="true"
          tabindex="-1"
          :aria-label="mode === 'create' ? 'Create task' : `Task ${form.id || ''}`"
          :class="{
            'task-panel--drag-active': attachmentsDragActive,
            'task-panel--large': largeView,
            'task-panel--split': splitLayout,
          }"
          @dragenter.capture="onAttachmentsDragEnter"
          @dragover.capture="onAttachmentsDragOver"
          @dragleave.capture="onAttachmentsDragLeave"
          @drop.capture="onAttachmentsDrop"
        >
          <header class="task-panel__header">
            <div class="task-panel__title">
              <span v-if="mode === 'edit'" class="task-panel__id">{{ form.id }}</span>
              <h2>{{ mode === 'create' ? 'Create task' : form.title || 'Task details' }}</h2>
              <span
                v-if="form.status"
                class="badge task-panel__status-badge"
                :class="statusBadgeClass"
                :data-kind="statusKind(form.status, task.task_state?.is_done, projectWaitingStatesFor(form.project))"
                data-testid="task-panel-status-badge"
                ><span class="status-mark" aria-hidden="true"></span>{{ form.status }}</span
              >
              <ReviewBadge
                v-if="mode === 'edit' && latestReviewComment?.review"
                :review="latestReviewComment.review"
                class="task-panel__review-badge"
                data-testid="task-panel-review-badge"
              />
              <FeatureSlot name="task-badge" v-if="mode === 'edit'" :task-id="form.id" label />
              <span v-if="isDeleted" class="badge task-panel__deleted-badge" data-testid="task-panel-deleted-badge"
                >Deleted</span
              >
              <span v-if="isArchived" class="badge task-panel__deleted-badge" data-testid="task-panel-archived-badge"
                >Archived</span
              >
            </div>
            <div class="task-panel__header-actions">
              <UiButton
                v-if="mode === 'edit' && task.id && !isReadOnly"
                variant="ghost"
                type="button"
                data-testid="task-archive"
                title="Move this task into the project's archive (read-only)"
                :disabled="archiveSubmitting"
                @click="setTaskArchived(true)"
              >
                {{ archiveSubmitting ? 'Archiving…' : 'Archive' }}
              </UiButton>
              <UiButton
                v-if="mode === 'edit' && hasSyncRemotes"
                class="task-panel__header-sync"
                variant="ghost"
                type="button"
                :disabled="syncDialogSubmitting"
                @click="openSyncDialog"
              >
                <IconGlyph name="refresh" />
                <span>Sync issue</span>
              </UiButton>
              <UiButton
                variant="ghost"
                icon-only
                type="button"
                class="task-panel__view-toggle"
                data-testid="task-view-toggle"
                :aria-pressed="largeView ? 'true' : 'false'"
                :aria-label="largeView ? 'Switch to side panel' : 'Switch to large view'"
                :title="largeView ? 'Switch to side panel' : 'Switch to large view'"
                @click="largeView = !largeView"
              >
                <IconGlyph :name="largeView ? 'collapse' : 'expand'" />
              </UiButton>
              <UiButton
                variant="ghost"
                icon-only
                type="button"
                aria-label="Close panel"
                title="Close panel"
                @click="requestClose()"
              >
                <IconGlyph name="close" />
              </UiButton>
            </div>
          </header>

          <section v-if="missing" class="task-panel__loading" data-testid="task-panel-missing">
            <p class="task-panel__missing">
              <strong>{{ props.taskId }} is not on this server.</strong>
              <span v-if="missingProject" class="muted">
                No project {{ missingProject }} here: open it on the server that serves {{ missingProject }}.
              </span>
            </p>
          </section>
          <section class="task-panel__body" v-else-if="!loading">
            <div
              v-if="externalConflicts.length"
              class="task-panel__conflict-banner"
              role="alert"
              data-testid="task-panel-conflict"
            >
              <div class="task-panel__conflict-text">
                <strong>Changed elsewhere</strong>
                <span class="muted">
                  {{ externalConflicts.map((entry) => entry.label).join(', ') }}
                  {{ externalConflicts.length === 1 ? 'was' : 'were' }} changed outside this panel while you were
                  editing. Your text is not saved until you choose.
                </span>
              </div>
              <div class="task-panel__conflict-actions">
                <UiButton type="button" data-testid="task-panel-conflict-reload" @click="reloadConflicts">
                  Reload theirs
                </UiButton>
                <UiButton
                  variant="primary"
                  type="button"
                  data-testid="task-panel-conflict-keep"
                  @click="() => void keepMineConflicts()"
                >
                  Keep mine
                </UiButton>
              </div>
            </div>
            <div v-if="isDeleted" class="task-panel__deleted-banner" role="alert" data-testid="task-deleted-banner">
              <div class="task-panel__deleted-banner-text">
                <strong>Deleted{{ deletedAtLabel }}</strong>
                <span class="muted">
                  This task is in the trash and read-only. Restore it to edit, comment, or attach files.
                </span>
              </div>
              <div class="task-panel__deleted-banner-actions">
                <UiButton
                  variant="primary"
                  type="button"
                  data-testid="task-restore"
                  :disabled="restoreSubmitting"
                  @click="restoreDeletedTask"
                >
                  {{ restoreSubmitting ? 'Restoring…' : 'Restore' }}
                </UiButton>
                <UiButton
                  variant="danger"
                  type="button"
                  :disabled="restoreSubmitting"
                  @click="hardDeleteDialogOpen = true"
                >
                  Delete permanently…
                </UiButton>
              </div>
            </div>
            <div
              v-else-if="isArchived"
              class="task-panel__deleted-banner"
              role="status"
              data-testid="task-archived-banner"
            >
              <div class="task-panel__deleted-banner-text">
                <strong>Archived</strong>
                <span class="muted">This task is in the project archive and read-only. Unarchive it to change it.</span>
              </div>
              <div class="task-panel__deleted-banner-actions">
                <UiButton
                  variant="primary"
                  type="button"
                  data-testid="task-unarchive"
                  :disabled="archiveSubmitting"
                  @click="setTaskArchived(false)"
                >
                  {{ archiveSubmitting ? 'Unarchiving…' : 'Unarchive' }}
                </UiButton>
              </div>
            </div>
            <form class="task-panel__form" @submit.prevent="handleSubmit">
              <div class="task-panel__form-layout">
                <!-- DEV-92 / DEV-4: deleted and archived tasks are read-only; the
                     fieldset disables every nested form control in one place.
                     Mutations are also rejected server-side. The activity tabs
                     stay outside: they can be read, and hide their own edits (DEV-2180). -->
                <fieldset class="task-panel__form-fieldset" :disabled="isReadOnly">
                  <TaskPanelSummarySection
                    class="task-panel__main"
                    :part="splitLayout ? 'title' : 'all'"
                    :form="form"
                    :mode="mode"
                    :projects="projects"
                    :project-label="projectLabel"
                    :types="typeOptions"
                    :statuses="statusOptions"
                    :priorities="priorityOptions"
                    @fieldBlur="handleFieldBlur"
                    @projectChange="handleProjectChange"
                    @updateStatus="updateStatus"
                  />

                  <fieldset class="task-panel__group task-panel__main">
                    <legend>Details</legend>
                    <TaskPanelDescription :state="descriptionEditor" :read-only="isReadOnly" />
                    <TaskPanelAttachments :state="attachmentsState" />
                    <TaskPanelTagEditor
                      v-if="!splitLayout"
                      ref="tagEditorRef"
                      :tags="form.tags"
                      :configured-tags="configTagOptions"
                      :known-tags="knownTags"
                      :allow-custom-tags="allowCustomTags"
                      :project="form.project"
                      @update:tags="setTags"
                      @discoveredTags="mergeKnownTags"
                    />
                  </fieldset>

                  <TaskPanelChildrenSection
                    v-if="mode === 'edit' && task.child_progress?.total"
                    class="task-panel__main"
                    :progress="task.child_progress"
                  />

                  <!-- DEV-239: the right-hand column of the large view; flat in the side panel. -->
                  <div class="task-panel__side">
                    <TaskPanelSummarySection
                      v-if="splitLayout"
                      part="fields"
                      :form="form"
                      :mode="mode"
                      :projects="projects"
                      :project-label="projectLabel"
                      :types="typeOptions"
                      :statuses="statusOptions"
                      :priorities="priorityOptions"
                      @fieldBlur="handleFieldBlur"
                      @projectChange="handleProjectChange"
                      @updateStatus="updateStatus"
                    />
                    <TaskPanelOwnershipSection
                      :labelled="splitLayout"
                      :form="form"
                      :ordered-known-users="orderedKnownUsers"
                      :whoami="whoami"
                      :profiles="assigneeProfiles"
                      @setOwner="setOwner"
                      @fieldBlur="handleFieldBlur"
                    />
                    <div v-if="splitLayout" class="task-panel__group">
                      <TaskPanelTagEditor
                        ref="tagEditorRef"
                        :tags="form.tags"
                        :configured-tags="configTagOptions"
                        :known-tags="knownTags"
                        :allow-custom-tags="allowCustomTags"
                        :project="form.project"
                        @update:tags="setTags"
                        @discoveredTags="mergeKnownTags"
                      />
                    </div>

                    <TaskPanelSprintsSection
                      v-if="sprintsLoading || hasSprints"
                      :loading="sprintsLoading"
                      :assigned-sprints="assignedSprints"
                      :assigned-sprint-notice="assignedSprintNotice"
                      :state="sprintAssignment"
                    />

                    <TaskPanelReleasesSection
                      v-if="releaseList.length || form.releases.length"
                      :releases="form.releases"
                      :release-list="releaseList"
                      :loading="releasesLoading"
                      :disabled="isReadOnly"
                      @update:releases="setReleases"
                    />

                    <FeatureSlot name="task-panel-cost" v-if="mode === 'edit' && task.id" :task-id="task.id" />

                    <TaskPanelCustomFieldsSection
                      :custom-fields="customFields"
                      :custom-field-keys="customFieldKeys"
                      :new-field-key="newField.key"
                      :new-field-value="newField.value"
                      :allow-new-fields="allowNewCustomFields"
                      :version-fields="configVersionFields"
                      :known-values="knownFieldValues"
                      @updateCustomFieldKey="updateCustomFieldKey"
                      @updateCustomFieldValue="updateCustomFieldValue"
                      @updateNewFieldKey="updateNewFieldKey"
                      @updateNewFieldValue="updateNewFieldValue"
                      @addField="addField"
                      @removeField="removeField"
                      @commit="commitCustomFields"
                    />
                  </div>
                </fieldset>

                <section class="task-panel__group task-panel__activity task-panel__main">
                  <div class="task-panel__tabs" role="tablist">
                    <button
                      v-for="tab in activityTabs"
                      :key="tab.id"
                      type="button"
                      class="task-panel__tab"
                      :class="{ 'task-panel__tab--active': activityTab === tab.id }"
                      role="tab"
                      :aria-selected="activityTab === tab.id"
                      @click="activityTab = tab.id"
                    >
                      {{ tab.label }}
                    </button>
                  </div>

                  <TaskPanelCommentsTab
                    v-if="activityTab === 'comments'"
                    :mode="mode"
                    :task="task"
                    :new-comment="newComment"
                    :submitting="submitting"
                    :editing-comment-index="editingCommentIndex"
                    :editing-comment-text="editingCommentText"
                    :editing-comment-submitting="editingCommentSubmitting"
                    :format-date="formatDate"
                    :set-editing-textarea="setEditingCommentTextarea"
                    :answering-question="answeringQuestion"
                    :read-only="isReadOnly"
                    @reload="reloadTask"
                    @startEdit="startEditComment"
                    @saveEdit="saveCommentEdit"
                    @cancelEdit="cancelEditComment"
                    @delete="deleteComment"
                    @restore="restoreComment"
                    @addComment="addComment"
                    @answer="answerQuestion"
                    @update:newComment="updateNewComment"
                    @update:editingCommentText="updateEditingCommentText"
                  />

                  <TaskPanelRelationshipsTab
                    v-else-if="activityTab === 'relationships'"
                    :mode="mode"
                    :relationships="relationships"
                    :task-id="task.id"
                    :project="form.project"
                    :disabled="isReadOnly || !ready"
                    :disabled-hint="relationshipsHint"
                    :mutate="mutateRelationship"
                  />

                  <TaskPanelTimelineTab
                    v-else-if="activityTab === 'timeline'"
                    :mode="mode"
                    :task-id="task.id"
                    :revision="`${task.history?.length ?? 0}-${task.comments?.length ?? 0}`"
                    :format-date="formatDate"
                    :format-field-name="formatFieldName"
                    :format-change-value="formatChangeValue"
                    :format-commit="formatCommit"
                  />

                  <TaskPanelCommitsTab
                    v-else-if="activityTab === 'commits'"
                    :mode="mode"
                    :commit-history="commitHistory"
                    :commits-loading="commitsLoading"
                    :commits-error="commitsError"
                    :format-commit="formatCommit"
                    :format-date="formatDate"
                    @refresh="refreshCommits"
                  />

                  <TaskPanelReferencesTab
                    v-else
                    :mode="mode"
                    :task="task"
                    :read-only="isReadOnly"
                    :project-config="projectConfig"
                    :attachments-dir="attachmentsDir"
                    :hovered-reference-code="hoveredReferenceCode"
                    :hovered-reference-style="hoveredReferenceStyle"
                    :hovered-reference-loading="hoveredReferenceLoading"
                    :hovered-reference-error="hoveredReferenceError"
                    :hovered-reference-snippet="hoveredReferenceSnippet"
                    :hovered-reference-can-expand="hoveredReferenceCanExpand"
                    :hovered-reference-can-expand-before="hoveredReferenceCanExpandBefore"
                    :hovered-reference-can-expand-after="hoveredReferenceCanExpandAfter"
                    :on-reference-enter="onReferenceEnter"
                    :on-reference-leave="onReferenceLeave"
                    :on-reference-preview-enter="onReferencePreviewEnter"
                    :on-reference-preview-leave="onReferencePreviewLeave"
                    :expand-reference-snippet="expandReferenceSnippet"
                    :is-reference-line-highlighted="isReferenceLineHighlighted"
                    :set-reference-preview-element="setReferencePreviewElement"
                    :reference-response="referenceResponse"
                    @reload="reloadTask"
                  />
                </section>

                <footer class="task-panel__footer task-panel__main">
                  <div v-if="Object.keys(errors).length" class="task-panel__errors">
                    <p v-for="(message, field) in errors" :key="field">{{ message }}</p>
                  </div>
                  <UiButton v-if="mode === 'create' && errors.config" type="button" @click="onProjectChange"
                    >Retry configuration</UiButton
                  >
                  <UiButton v-if="mode === 'create'" variant="primary" type="submit" :disabled="!canCreate">
                    {{ submitting ? 'Creating…' : 'Create task' }}
                  </UiButton>
                </footer>
              </div>
            </form>
          </section>

          <section v-else class="task-panel__loading">
            <UiLoader size="md">Loading task…</UiLoader>
          </section>

          <div v-if="attachmentsDragActive" class="task-panel__drop-overlay" aria-hidden="true">
            <div class="task-panel__drop-overlay-card">
              <strong>{{ attachmentsDropLabel }}</strong>
              <span v-if="attachmentsUploading" class="muted">Uploading…</span>
              <span v-else-if="addingLinkReferences" class="muted">Adding…</span>
            </div>
          </div>
        </section>
      </div>
    </Transition>
  </Teleport>
  <UiModal :open="discardDraftOpen" size="sm" aria-label="Discard this draft?" @close="discardDraftOpen = false">
    <div class="task-panel-dialog__form" data-testid="task-panel-discard-draft">
      <header class="task-panel-dialog__header">
        <h2>Discard this draft?</h2>
      </header>
      <p class="muted">The new task has not been created yet. Closing now throws away what you entered.</p>
      <footer class="task-panel-dialog__footer">
        <UiButton variant="danger" type="button" data-testid="task-panel-discard-confirm" @click="discardDraft">
          Discard
        </UiButton>
        <UiButton
          variant="ghost"
          type="button"
          data-autofocus
          data-testid="task-panel-discard-cancel"
          @click="discardDraftOpen = false"
        >
          Keep editing
        </UiButton>
      </footer>
    </div>
  </UiModal>
  <TaskMoveDialog
    v-if="mode === 'edit' && task.id"
    :open="moveDialogOpen"
    :task-id="task.id"
    :initial-target="moveTarget"
    :projects="projects"
    @close="moveDialogOpen = false"
    @moved="onTaskMoved"
  />
  <SprintAssignDialog
    v-model:selection="sprintDialogSelection"
    v-model:allow-closed="sprintDialogAllowClosed"
    :open="sprintDialogOpen"
    :title="sprintDialogTitle"
    :mode="sprintDialogMode"
    :options="dialogSprintOptions"
    :submitting="sprintDialogSubmitting"
    @close="closeSprintDialog()"
    @submit="submitSprintDialog"
  />
  <TaskPanelSyncDialog :state="sync" />
  <TaskPanelHardDeleteDialog :state="lifecycle" />
</template>

<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import type { TaskDTO, TaskMoveResponse } from '../api/types'
import FeatureSlot from '../features/FeatureSlot'
import { useTaskPanelState } from '../composables/useTaskPanelState'
import { useTaskDescriptionEditor } from '../composables/task-panel/useTaskDescriptionEditor'
import { useTaskPanelAttachments } from '../composables/task-panel/useTaskPanelAttachments'
import { useTaskPanelLifecycle } from '../composables/task-panel/useTaskPanelLifecycle'
import { useTaskPanelSprintAssignment } from '../composables/task-panel/useTaskPanelSprintAssignment'
import { useTaskPanelProjectConfig } from '../composables/task-panel/useTaskPanelProjectConfig'
import { useTaskPanelSync } from '../composables/task-panel/useTaskPanelSync'
import { extractUrlsFromText } from '../utils/taskAttachments'
import { isDeletedTask, projectPrefixOfTaskId } from '../utils/text'
import { setTaskPanelCommands } from '../composables/useTaskPanelController'
import { provideFileProject } from '../composables/useFileViewer'
import { recordRecentTask } from '../utils/recentTasks'
import { statusKind } from '../utils/statusKind'
import { projectWaitingStatesFor } from '../composables/useCompletionPolicy'
import { latestReview } from '../utils/reviews'
import { readTaskViewPreference } from '../utils/preferences'
import IconGlyph from './IconGlyph.vue'
import ReviewBadge from './ReviewBadge.vue'
import SprintAssignDialog from './SprintAssignDialog.vue'
import UiButton from './UiButton.vue'
import UiLoader from './UiLoader.vue'
import UiModal from './UiModal.vue'
import TaskPanelAttachments from './task-panel/TaskPanelAttachments.vue'
import TaskPanelDescription from './task-panel/TaskPanelDescription.vue'
import TaskPanelHardDeleteDialog from './task-panel/TaskPanelHardDeleteDialog.vue'
import TaskPanelSprintsSection from './task-panel/TaskPanelSprintsSection.vue'
import TaskPanelSyncDialog from './task-panel/TaskPanelSyncDialog.vue'
import TaskPanelCommentsTab from './task-panel/TaskPanelCommentsTab.vue'
import TaskPanelCommitsTab from './task-panel/TaskPanelCommitsTab.vue'
import TaskPanelCustomFieldsSection from './task-panel/TaskPanelCustomFieldsSection.vue'
import TaskPanelTimelineTab from './task-panel/TaskPanelTimelineTab.vue'
import TaskPanelOwnershipSection from './task-panel/TaskPanelOwnershipSection.vue'
import TaskPanelReferencesTab from './task-panel/TaskPanelReferencesTab.vue'
import TaskPanelRelationshipsTab from './task-panel/TaskPanelRelationshipsTab.vue'
import TaskPanelChildrenSection from './task-panel/TaskPanelChildrenSection.vue'
import TaskPanelSummarySection from './task-panel/TaskPanelSummarySection.vue'
import TaskPanelTagEditor from './task-panel/TaskPanelTagEditor.vue'
import TaskPanelReleasesSection from './task-panel/TaskPanelReleasesSection.vue'
import TaskMoveDialog from './TaskMoveDialog.vue'
import { showToast } from './toast'
import { useModalStack } from '../composables/useModalStack'

const props = defineProps<{
  open: boolean
  taskId?: string | null
  initialProject?: string | null
  initialStatus?: string | null
  initialDueDate?: string | null
  /** DEV-104: concrete sprint id prefilled into a create-mode draft. */
  initialSprint?: number | null
  focusSection?: string | null
  /** DEV-92: bumped by TaskPanelHost on external lifecycle transitions. */
  lifecycleReload?: number
}>()
const emit = defineEmits<{
  (e: 'close'): void
  (e: 'created', task: TaskDTO): void
  (e: 'updated', task: TaskDTO): void
  (e: 'restored', task: TaskDTO): void
  (e: 'redirected', id: string): void
}>()

const panel = useTaskPanelState(props, emit)
const {
  mode,
  applyPatch,
  ready,
  projects,
  statusOptions,
  priorityOptions,
  typeOptions,
  loading,
  missing,
  submitting,
  canCreate,
  task,
  form,
  statusBadgeClass,
  hoveredReferenceCode,
  hoveredReferenceStyle,
  hoveredReferenceLoading,
  hoveredReferenceError,
  hoveredReferenceSnippet,
  hoveredReferenceCanExpand,
  hoveredReferenceCanExpandBefore,
  hoveredReferenceCanExpandAfter,
  onReferenceEnter,
  onReferenceLeave,
  onReferencePreviewEnter,
  onReferencePreviewLeave,
  expandReferenceSnippet,
  isReferenceLineHighlighted,
  setReferencePreviewElement,
  errors,
  knownTags,
  allowCustomTags,
  configTagOptions,
  customFields,
  customFieldKeys,
  newField,
  allowNewCustomFields,
  configVersionFields,
  knownFieldValues,
  activityTabs,
  activityTab,
  commitHistory,
  commitsLoading,
  commitsError,
  sprintsLoading,
  assignedSprints,
  hasAssignedSprints,
  assignedSprintNotice,
  sprintOptions,
  sprintLookup,
  hasSprints,
  releaseList,
  releasesLoading,
  relationships,
  mutateRelationship,
  mergeKnownTags,
  projectLabel,
  commitCustomFields,
  addField,
  removeField,
  setTags,
  updateCustomFieldKey,
  updateCustomFieldValue,
  updateNewFieldKey,
  updateNewFieldValue,
  handleFieldBlur: handleFieldBlurBase,
  onFieldBlur: onFieldBlurBase,
  closePanel,
  requestClose,
  setBeforeClose,
  externalConflicts,
  mergeServerTask,
  reloadConflicts,
  keepMineConflicts,
  handleSubmit,
  updateStatus,
  reloadTask,
  invalidateTaskRequests,
  formatDate,
  formatCommit,
  formatFieldName,
  formatChangeValue,
  onProjectChange,
  refreshCommits,
  newComment,
  editingCommentIndex,
  editingCommentText,
  editingCommentSubmitting,
  setEditingCommentTextarea,
  updateNewComment,
  updateEditingCommentText,
  addComment,
  startEditComment,
  cancelEditComment,
  saveCommentEdit,
  deleteComment,
  restoreComment,
  answeringQuestion,
  answerQuestion,
  orderedKnownUsers,
  assigneeProfiles,
  setOwner,
  whoami,
  refreshSprints,
  attachmentsDir,
  setAfterCreate,
  requestScope,
} = panel

// Named apart from the taskId prop, which it would otherwise shadow.
const panelTaskId = computed(() => (task.id || '').trim())
// A project prefix this server has no project for: the ticket lives on another server (DEV-1080).
const missingProject = computed(() => {
  const prefix = projectPrefixOfTaskId(props.taskId)
  return prefix && !projects.value.some((project) => project.prefix === prefix) ? prefix : ''
})
/** DEV-489: the newest review's verdict shows next to the status. */
const latestReviewComment = computed(() => latestReview(task.comments))

// DEV-1019: file names in this ticket refer to its project's repository.
provideFileProject(() => projectPrefixOfTaskId(task.id || props.taskId))

// DEV-198: offer this task's actions to the command palette and remember it
// as a recent task, while an existing, editable task is shown.
const paletteTaskId = computed(() =>
  mode.value === 'edit' && ready.value && panelTaskId.value && !isDeletedTask(task) && !task.archived
    ? panelTaskId.value
    : '',
)
watch(
  () => [paletteTaskId.value, task.title, task.status, task.priority, statusOptions.value, priorityOptions.value],
  () => {
    const id = paletteTaskId.value
    if (!id) {
      setTaskPanelCommands(null)
      return
    }
    recordRecentTask(id, task.title || '')
    setTaskPanelCommands({
      taskId: id,
      title: task.title || '',
      status: task.status || '',
      priority: task.priority || '',
      statuses: [...statusOptions.value],
      priorities: [...priorityOptions.value],
      setStatus: (status) => updateStatus(status),
      setPriority: (priority) => applyPatch({ priority }),
      assignToMe: () => applyPatch({ assignee: '@me' }),
      isLargeView: () => largeView.value,
      toggleView: () => {
        largeView.value = !largeView.value
      },
      moveTask: () => openMoveDialog(),
    })
  },
  { immediate: true },
)
onUnmounted(() => setTaskPanelCommands(null))

// -- DEV-92: deleted (trash) task mode --------------------------------------

const lifecycle = useTaskPanelLifecycle({
  panel,
  isShown: (id) => props.open && task.id === id && props.taskId === id,
  onUpdated: (updated) => emit('updated', updated),
  onRestored: (restored) => emit('restored', restored),
})
const {
  isDeleted,
  isArchived,
  isReadOnly,
  archiveSubmitting,
  setTaskArchived,
  deletedAtLabel,
  restoreSubmitting,
  restoreDeletedTask,
  hardDeleteDialogOpen,
  rejectDeletedMutation,
} = lifecycle
const relationshipsHint = computed(() => {
  if (!isReadOnly.value) return undefined
  return `${isDeleted.value ? 'Restore' : 'Unarchive'} this task before changing relationships.`
})

// DEV-92: external delete/restore while this task's panel is open. The host
// bumps `lifecycleReload` from the SHARED store's reactivity (no duplicate
// SSE); only the currently loaded task reloads, discarding unsaved edits on
// external deletion (they are void — the server rejects writes on trash rows).
watch(
  () => props.lifecycleReload,
  async () => {
    if (!props.open) return
    if (mode.value !== 'edit' || !task.id) return
    if (props.taskId && task.id !== props.taskId) return
    invalidateTaskRequests()
    referenceMutations.resetPendingRemovals()
    try {
      await reloadTask()
    } catch {
      // reloadTask surfaces its own failure state; the next lifecycle
      // transition or manual reopen retries.
    }
  },
)

const sprintAssignment = useTaskPanelSprintAssignment({
  panel,
  isOpen: () => props.open,
  taskIdProp: () => props.taskId,
  rejectDeletedMutation,
})
const {
  sprintDialogOpen,
  sprintDialogSubmitting,
  sprintDialogMode,
  sprintDialogSelection,
  sprintDialogAllowClosed,
  sprintDialogTitle,
  dialogSprintOptions,
  closeSprintDialog,
  submitSprintDialog,
} = sprintAssignment

const projectConfig = useTaskPanelProjectConfig({ isOpen: () => props.open, panelTaskId })
const sync = useTaskPanelSync({
  isOpen: () => props.open,
  panelTaskId,
  projectConfig,
  reloadTask,
  rejectDeletedMutation,
})
const { hasSyncRemotes, syncDialogSubmitting, openSyncDialog } = sync

const attachmentsState = useTaskPanelAttachments({
  panel,
  props,
  panelTaskId,
  isReadOnly,
  rejectDeletedMutation,
  onUpdated: (updated) => emit('updated', updated),
})
const {
  showLinksInAttachmentsPreference,
  autoDetectLinksPreference,
  referenceMutations,
  attachmentsUploading,
  addingLinkReferences,
  stagedFiles,
  stagedLinks,
  attachmentsDragActive,
  attachmentsDropLabel,
  onAttachmentsDragEnter,
  onAttachmentsDragOver,
  onAttachmentsDragLeave,
  onAttachmentsDrop,
  referenceResponse,
} = attachmentsState

async function detectAndAttachLinksFromTaskText() {
  if (!autoDetectLinksPreference.value) return
  if (!showLinksInAttachmentsPreference.value) return
  if (mode.value !== 'edit' || !task.id) return
  if (attachmentsUploading.value || addingLinkReferences.value) return

  const urls = extractUrlsFromText(`${form.title || ''}\n${form.description || ''}`)
  if (!urls.length) return
  await referenceMutations.attachLinksFromText(urls)
}

const handleFieldBlur = async (field: string) => {
  await handleFieldBlurBase(field)
  if (field === 'title') {
    await detectAndAttachLinksFromTaskText()
  }
}

/** DEV-393: drafts keep releases for the create request; saved tasks update at once. */
function setReleases(ids: number[]) {
  if (rejectDeletedMutation('changing releases')) return
  form.releases = ids
  if (mode.value === 'edit') void onFieldBlurBase('releases')
}

const onFieldBlur = async (field: string) => {
  await onFieldBlurBase(field)
  if (field === 'description') {
    await detectAndAttachLinksFromTaskText()
  }
}

const descriptionEditor = useTaskDescriptionEditor({
  panel,
  isDeleted,
  isArchived,
  attachments: attachmentsState,
  save: () => onFieldBlur('description'),
})

// DEV-239: side panel or large view. Each time the panel opens it starts from
// the preference for new or existing tasks; the header button switches until
// it closes, including while moving between tasks.
const largeView = ref(false)
watch(
  () => [props.open, mode.value] as const,
  ([isOpen, currentMode], previous) => {
    if (!isOpen || previous?.[0]) return
    largeView.value = readTaskViewPreference(currentMode === 'create' ? 'new' : 'existing') === 'large'
  },
  { immediate: true },
)

// The large view splits into two columns once the panel itself is this wide;
// narrower windows keep it in one column like the side panel.
const SPLIT_MIN_WIDTH = 900
const panelRef = ref<HTMLElement | null>(null)
const panelWidth = ref(0)
let panelObserver: ResizeObserver | null = null
watch(panelRef, (element) => {
  panelObserver?.disconnect()
  panelObserver = null
  if (!element || typeof ResizeObserver === 'undefined') return
  panelObserver = new ResizeObserver(() => {
    panelWidth.value = element.clientWidth
  })
  panelObserver.observe(element)
  panelWidth.value = element.clientWidth
})
onUnmounted(() => panelObserver?.disconnect())
const overlayRef = ref<HTMLElement | null>(null)
useModalStack({
  open: () => props.open,
  overlay: overlayRef,
  dialog: panelRef,
  onClose: () => requestClose('escape'),
  focusDialog: true,
})
const splitLayout = computed(() => largeView.value && panelWidth.value >= SPLIT_MIN_WIDTH)

// -- DEV-263: closing never drops typing silently ----------------------------

const discardDraftOpen = ref(false)
watch(
  () => [props.open, props.taskId],
  () => {
    discardDraftOpen.value = false
  },
)

/** A create draft holds something the user entered (defaults don't count). */
function hasCreateDraft(): boolean {
  if (mode.value !== 'create') return false
  if ((form.title || '').trim() || (form.description || '').trim()) return true
  if (stagedFiles.value.length || stagedLinks.value.length) return true
  return Object.values(relationships).some((value) => (value || '').trim())
}

/**
 * Save the field being edited before the panel goes away, as leaving it
 * would. The close button gets this through the blur its press causes;
 * Escape and the description editor (which saves after a delay) need it here.
 */
function flushFocusedField() {
  if (mode.value !== 'edit') return
  const active = document.activeElement
  if (active instanceof HTMLElement && panelRef.value?.contains(active)) active.blur()
  descriptionEditor.flushDescription()
}

setBeforeClose((source) => {
  flushFocusedField()
  if (source === 'escape' && hasCreateDraft()) {
    discardDraftOpen.value = true
    return false
  }
  return true
})

function discardDraft() {
  discardDraftOpen.value = false
  closePanel()
}

// DEV-183: choosing another project for an existing task moves it there.
const moveDialogOpen = ref(false)
const moveTarget = ref('')

function openMoveDialog(target = '') {
  if (mode.value !== 'edit' || !task.id || isReadOnly.value) return
  moveTarget.value = target
  moveDialogOpen.value = true
}

function handleProjectChange() {
  if (mode.value !== 'edit') {
    void onProjectChange()
    return
  }
  const current = projectPrefixOfTaskId(task.id || '') || ''
  const chosen = form.project
  // The select shows where the task is until the move happens. Reset it on
  // the next tick, so the select element sees the value change back.
  void nextTick(() => {
    form.project = current
  })
  if (chosen && chosen !== current) openMoveDialog(chosen)
}

function onTaskMoved(response: TaskMoveResponse) {
  moveDialogOpen.value = false
  showToast(`Moved ${response.from} to ${response.to}`)
  emit('updated', response.task)
  emit('redirected', response.to)
}

const tagEditorRef = ref<{ openTagDialog: () => void } | null>(null)

watch(
  [() => props.open, () => props.focusSection, () => loading.value],
  ([isOpen, section, isLoading]) => {
    if (!isOpen || isLoading) return
    if (section !== 'tags') return
    nextTick(() => {
      tagEditorRef.value?.openTagDialog()
    })
  },
  { immediate: true },
)
</script>

<style src="./task-panel/task-panel.css"></style>

<style scoped>
.task-panel__overlay {
  position: fixed;
  inset: 0;
  background: var(--color-dialog-overlay);
  display: flex;
  justify-content: flex-end;
  z-index: var(--z-drawer);
}

.task-panel {
  width: min(640px, 100%);
  height: 100%;
  background: var(--color-bg, var(--bg));
  display: flex;
  flex-direction: column;
  position: relative;
  outline: none;
  box-shadow: var(--shadow-dialog);
  border-left: 1px solid var(--color-border, var(--border));
}

/* DEV-1059: on a narrow panel the actions wrap under the title instead of
   squeezing it to a word per line. */
.task-panel__header {
  padding: var(--space-4, 1rem) var(--space-4, 1rem) var(--space-3, 0.75rem);
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  align-items: flex-start;
  border-bottom: 1px solid var(--color-border, var(--border));
  gap: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
}

.task-panel__title {
  flex: 1 1 16rem;
  min-width: 0;
}

.task-panel__status-badge {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.task-panel__title h2 {
  margin: 0;
  font-size: var(--text-lg, 1.25rem);
}

.task-panel__id {
  display: block;
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted, var(--muted));
}

.task-panel__header-actions {
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  margin-left: auto;
}

.task-panel__header-sync {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.task-panel__status-badge {
  align-self: center;
  white-space: nowrap;
}

.task-panel__review-badge {
  align-self: center;
  margin-left: var(--space-1, 0.25rem);
}

.task-panel__body {
  flex: 1;
  overflow-y: auto;
  overflow-x: visible;
  padding: var(--space-4, 1rem);
}

.task-panel__form {
  display: flex;
  flex-direction: column;
  gap: var(--space-4, 1rem);
}

/* DEV-92: read-only shell + trash banner for deleted tasks. */
.task-panel__form-layout {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: var(--space-4, 1rem);
}

.task-panel__form-fieldset,
.task-panel__side {
  display: contents;
}

/* Neither the fieldset nor the side column has a box of its own to dim. */
.task-panel__form-fieldset:disabled > .task-panel__main,
.task-panel__form-fieldset:disabled > .task-panel__side > * {
  opacity: 0.75;
}

.task-panel__deleted-badge {
  border: 1px solid color-mix(in oklab, var(--color-danger) 45%, transparent);
  background: color-mix(in oklab, var(--color-danger) 12%, transparent);
  color: var(--color-danger-strong);
}

.task-panel__deleted-banner {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: var(--space-3, 0.75rem);
  flex-wrap: wrap;
  padding: var(--space-3, 0.75rem);
  margin-bottom: var(--space-3, 0.75rem);
  border: 1px solid color-mix(in oklab, var(--color-danger) 40%, transparent);
  border-left: 3px solid var(--color-danger);
  border-radius: var(--radius-md, 0.375rem);
  background: color-mix(in oklab, var(--color-danger) 8%, transparent);
}

.task-panel__deleted-banner-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.task-panel__deleted-banner-actions {
  display: flex;
  gap: var(--space-2, 0.5rem);
  flex-wrap: wrap;
}

.task-panel__conflict-banner {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: var(--space-3, 0.75rem);
  flex-wrap: wrap;
  padding: var(--space-3, 0.75rem);
  margin-bottom: var(--space-3, 0.75rem);
  border: 1px solid color-mix(in oklab, var(--color-warning) 45%, transparent);
  border-left: 3px solid var(--color-warning);
  border-radius: var(--radius-md, 0.375rem);
  background: color-mix(in oklab, var(--color-warning) 10%, transparent);
}

.task-panel__conflict-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.task-panel__conflict-actions {
  display: flex;
  gap: var(--space-2, 0.5rem);
  flex-wrap: wrap;
}

.task-panel--drag-active {
  box-shadow: var(--focus-ring);
}

.task-panel__drop-overlay {
  position: absolute;
  inset: 0;
  pointer-events: none;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: var(--space-4, 1rem);
  z-index: var(--z-sticky);
  background: color-mix(in oklab, var(--color-bg, var(--bg)) 35%, transparent);
  backdrop-filter: blur(1px);
}

.task-panel__drop-overlay-card {
  display: inline-flex;
  flex-direction: column;
  gap: var(--space-1, 0.25rem);
  padding: var(--space-3, 0.75rem) var(--space-4, 1rem);
  border-radius: var(--radius-lg, 0.5rem);
  border: 1px dashed var(--color-border, var(--border));
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 88%, transparent);
  text-align: center;
  box-shadow: var(--shadow-dialog);
}

.task-panel__footer {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: var(--space-3, 0.75rem);
}

.task-panel__errors {
  color: var(--color-danger-strong);
  font-size: var(--text-sm, 0.875rem);
}

.task-panel__loading {
  flex: 1;
  display: flex;
  justify-content: center;
  align-items: center;
}

.task-panel__missing {
  display: grid;
  gap: var(--space-2, 0.5rem);
  max-width: 28rem;
  margin: 0;
  padding: var(--space-4, 1rem);
  text-align: center;
}

.task-panel-enter-from,
.task-panel-leave-to {
  opacity: 0;
  transform: translateX(40px);
}

/* -- DEV-239: large view ---------------------------------------------------- */

.task-panel__overlay--large {
  justify-content: center;
  align-items: center;
  padding: var(--space-5, 1.5rem);
}

.task-panel--large {
  width: min(1280px, 100%);
  border: 1px solid var(--color-border, var(--border));
  border-radius: var(--radius-lg, 0.75rem);
  overflow: hidden;
}

.task-panel--large .task-panel__header,
.task-panel--large .task-panel__body {
  padding-inline: var(--space-5, 1.5rem);
}

.task-panel__overlay--large.task-panel-enter-from,
.task-panel__overlay--large.task-panel-leave-to {
  transform: translateY(12px);
}

/* Two columns once the large view is wide enough (splitLayout): the task on
   the left, its properties in a right column that stays in view and scrolls on
   its own. */
.task-panel--split .task-panel__body {
  container-type: size;
}

.task-panel--split .task-panel__form-layout {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(300px, 360px);
  grid-template-rows: repeat(4, auto) 1fr;
  align-items: start;
  gap: var(--space-4, 1rem) var(--space-5, 1.5rem);
}

.task-panel--split .task-panel__main {
  grid-column: 1;
}

.task-panel--split .task-panel__side {
  grid-column: 2;
  grid-row: 1 / -1;
  position: sticky;
  top: 0;
  max-height: 100cqh;
  overflow-y: auto;
  overscroll-behavior: contain;
  display: flex;
  flex-direction: column;
  gap: var(--space-4, 1rem);
}

/* The title is edited in place as the heading, so the header keeps only the
   ID and badges. */
.task-panel--split .task-panel__title h2 {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip: rect(0 0 0 0);
  white-space: nowrap;
}

/* On phones both views fill the screen, so there is nothing to switch. */
@media (max-width: 720px) {
  .task-panel__view-toggle {
    display: none;
  }

  .task-panel__overlay--large {
    padding: 0;
  }

  .task-panel--large {
    border: 0;
    border-radius: 0;
  }
}

.task-panel-enter-active,
.task-panel-leave-active {
  transition: all var(--duration-med) var(--ease-standard);
}
</style>
