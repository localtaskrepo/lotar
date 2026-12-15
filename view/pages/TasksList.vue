<template>
  <section class="col" style="gap: 16px">
    <PageHeader
      clear-label="Clear filters"
      :can-clear="hasFilters"
      reload-label="Refresh tasks"
      :reloading="loading"
      @clear="clearFilters"
      @reload="retry"
    >
      <template #title>
        Tasks
        <span class="muted" v-if="totalCount">
          <template v-if="pageOffset === 0 && pageEnd === totalCount">({{ totalCount }})</template>
          <template v-else>({{ pageStart }}–{{ pageEnd }} / {{ totalCount }})</template>
        </span>
      </template>
      <template #view>
        <ColumnsMenu
          :open="columnsMenuOpen"
          :options="fieldOptions"
          :is-visible="isColumnVisible"
          :set-visible="setColumnVisible"
          label="Table columns"
          @update:open="columnsMenuOpen = $event"
          @reset="resetColumns"
        >
          <template #trigger="{ open, toggle }">
            <UiButton
              type="button"
              class="tasks-toolbar-btn"
              title="Configure columns"
              aria-label="Configure columns"
              :aria-expanded="open"
              @click="toggle"
            >
              <IconGlyph name="columns" aria-hidden="true" />
              <span class="tasks-toolbar-btn__label">Columns</span>
            </UiButton>
          </template>
        </ColumnsMenu>
      </template>
    </PageHeader>
    <div class="filter-card">
      <FilterBar
        ref="filterBarRef"
        :statuses="statuses"
        :priorities="priorities"
        :types="types"
        :sprint-options="sprintFilterOptions"
        :release-options="releaseFilterOptions"
        :tag-options="filterOptions.tags"
        :assignee-options="filterOptions.assignees"
        :custom-field-values="filterOptions.customFieldValues"
        :custom-field-options="availableCustomFields"
        :value="filter"
        storage-key="lotar.tasks.filter"
        @update:value="onFilterUpdate"
      >
        <template #actions>
          <UiButton
            v-if="hasTextSearch"
            type="button"
            class="tasks-toolbar-btn"
            :class="{ 'tasks-toolbar-btn--active': bestMatch }"
            aria-label="Best match first"
            title="Order the results by how well they match the search"
            :aria-pressed="bestMatch"
            data-testid="tasks-best-match"
            @click="toggleBestMatch"
          >
            <IconGlyph name="search" aria-hidden="true" />
            <span class="tasks-toolbar-btn__label">Best match</span>
          </UiButton>
          <UiButton
            type="button"
            class="tasks-toolbar-btn"
            :class="{ 'tasks-toolbar-btn--active': bulk }"
            aria-label="Bulk select"
            title="Bulk select"
            :aria-pressed="bulk"
            @click="toggleBulkMode"
          >
            <IconGlyph name="check" aria-hidden="true" />
            <span class="tasks-toolbar-btn__label">Bulk select</span>
          </UiButton>
          <span
            v-if="bulk"
            class="muted tasks-toolbar-selected"
            role="status"
            :aria-label="`Selected ${scopedSelection.length} of ${shownCount}`"
            title="Selection covers the rows on this page, and is cleared when the page or filters change."
          >
            <span class="tasks-toolbar-selected__label">Selected:</span>
            {{ scopedSelection.length }} / {{ shownCount }}
          </span>
          <div v-if="bulk" class="bulk-menu-wrapper">
            <UiButton
              icon-only
              type="button"
              aria-label="Bulk actions"
              title="Bulk actions"
              :disabled="disableBulkActions"
              ref="bulkMenuButton"
              @click.stop="toggleBulkMenu"
            >
              <IconGlyph name="dots-horizontal" />
            </UiButton>
            <div
              v-if="showBulkMenu"
              class="menu-popover card bulk-actions-menu"
              ref="bulkMenuPopover"
              role="menu"
              @click.stop
            >
              <button
                class="menu-item"
                type="button"
                :disabled="disableBulkActions"
                @click="handleBulkAction('assign')"
              >
                <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="user-add" /></span>
                <span class="menu-item__label">Assign…</span>
              </button>
              <button
                class="menu-item"
                type="button"
                :disabled="disableBulkActions"
                @click="handleBulkAction('unassign')"
              >
                <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="user-remove" /></span>
                <span class="menu-item__label">Clear assignee</span>
              </button>
              <button
                class="menu-item"
                type="button"
                data-testid="bulk-set-field"
                :disabled="disableBulkActions || !bulkFieldNames.length"
                @click="handleBulkAction('set-field')"
              >
                <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="edit" /></span>
                <span class="menu-item__label">Set field…</span>
              </button>
              <button
                class="menu-item"
                type="button"
                :disabled="disableSprintActions"
                @click="handleBulkAction('sprint-add')"
              >
                <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag" /></span>
                <span class="menu-item__label">Add to sprint…</span>
              </button>
              <button
                class="menu-item"
                type="button"
                :disabled="disableSprintActions"
                @click="handleBulkAction('sprint-remove')"
              >
                <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag-remove" /></span>
                <span class="menu-item__label">Remove from sprint…</span>
              </button>
              <button
                class="menu-item"
                type="button"
                :disabled="disableReleaseActions"
                @click="handleBulkAction('release-add')"
              >
                <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag" /></span>
                <span class="menu-item__label">Add to release…</span>
              </button>
              <button
                class="menu-item"
                type="button"
                :disabled="disableReleaseActions"
                @click="handleBulkAction('release-remove')"
              >
                <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag-remove" /></span>
                <span class="menu-item__label">Remove from release…</span>
              </button>
              <button
                class="menu-item danger"
                type="button"
                :disabled="disableBulkActions"
                @click="handleBulkAction('delete')"
              >
                <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="trash" /></span>
                <span class="menu-item__label">Delete tasks…</span>
              </button>
            </div>
          </div>
          <UiButton
            type="button"
            class="tasks-toolbar-btn"
            title="Export the current filtered view as CSV"
            aria-label="Export CSV"
            :disabled="exportDisabled"
            @click="exportCsv"
          >
            <IconGlyph name="download" aria-hidden="true" />
            <span class="tasks-toolbar-btn__label">Export</span>
          </UiButton>
        </template>
      </FilterBar>
    </div>

    <div v-if="error && hasTasks" class="card refresh-error" role="alert">
      <span class="refresh-error__message">Refresh failed: {{ error }}</span>
      <UiButton variant="ghost" type="button" :disabled="loading" @click="retry">Retry</UiButton>
    </div>

    <div class="col" style="gap: 16px">
      <UiLoader v-if="loading && !hasTasks" size="md" />
      <UiEmptyState
        v-else-if="searchError && !hasTasks"
        title="Check your search"
        :description="searchError"
        secondary-label="Clear filters"
        data-testid="tasks-search-error"
        @secondary="resetFilters"
      />
      <UiEmptyState
        v-else-if="error && !hasTasks"
        title="We couldn't load tasks"
        :description="error"
        primary-label="Retry"
        secondary-label="Clear filters"
        @primary="retry"
        @secondary="resetFilters"
      />
      <UiEmptyState
        v-else-if="!loading && !hasTasks"
        title="No tasks match your filters"
        description="Try adjusting filters or create a new task to get started."
        primary-label="New task"
        secondary-label="Clear filters"
        @primary="openCreate"
        @secondary="resetFilters"
      />
      <TaskTable
        v-else
        :tasks="shownTasks"
        :loading="loading || !selectionReady"
        :statuses="statuses"
        :sort="tableSort"
        :selectable="bulk"
        :selected-ids="selectedIds"
        :project-key="filter.project || ALL_PROJECTS_LAYOUT"
        :touches="activityTouches"
        :sprint-lookup="sprintLookup"
        :release-lookup="releaseLookup"
        @update:sort="onTableSort"
        @update:selected-ids="setSelectedIds"
        @open="view"
        @delete="openSingleDelete"
        @restore="restoreTask"
        @delete-forever="openSingleDeleteForever"
        @update-title="onUpdateTitle"
        @update-tags="onUpdateTags"
        @edit-tags="onEditTags"
        @set-status="onQuickStatus"
        @assign="openSingleAssign"
        @unassign="unassignOne"
        @sprint-add="openSingleSprintAdd"
        @sprint-remove="openSingleSprintRemove"
        @release-add="openReleaseDialog([$event], 'add')"
      />
    </div>

    <UiPagination
      v-if="hasTasks && totalPages > 1"
      :offset="pageOffset"
      :total="totalCount"
      :page-size="pageLimit"
      :disabled="loading"
      ariaLabel="Task list pagination"
      @page="goToPage"
    />

    <UiModal :open="assignDialogOpen" :aria-label="assignDialogTitle" @close="closeAssignDialog">
      <form class="col tasks-modal__form" @submit.prevent="submitAssignDialog">
        <header class="row tasks-modal__header">
          <div class="col" style="gap: 4px">
            <h2>{{ assignDialogTitle }}</h2>
            <p class="muted tasks-modal__hint">Pick a person or agent, or type a name.</p>
          </div>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close dialog"
            title="Close dialog"
            :disabled="assignDialogSubmitting"
            @click="closeAssignDialog"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <div class="col" style="gap: 4px">
          <label class="muted" for="tasks-assign-picker">Assignee</label>
          <AssigneePicker
            id="tasks-assign-picker"
            ref="assignPickerRef"
            v-model="assignInputValue"
            aria-label="Assignee"
            placeholder="Choose a person or agent"
            :people="assignPeople"
            :profiles="assignProfiles"
            :whoami="assignWhoami"
          />
        </div>
        <footer class="row tasks-modal__footer">
          <UiButton variant="primary" type="submit" :disabled="assignDialogSubmitting || !assignInputValue.trim()">
            {{ assignDialogSubmitting ? 'Assigning…' : assignDialogTitle }}
          </UiButton>
          <UiButton variant="ghost" type="button" :disabled="assignDialogSubmitting" @click="closeAssignDialog"
            >Cancel</UiButton
          >
        </footer>
      </form>
    </UiModal>

    <UiModal :open="fieldDialogOpen" :aria-label="fieldDialogTitle" @close="closeFieldDialog">
      <form class="col tasks-modal__form" data-testid="bulk-field-dialog" @submit.prevent="submitFieldDialog">
        <header class="row tasks-modal__header">
          <div class="col" style="gap: 4px">
            <h2>{{ fieldDialogTitle }}</h2>
            <p class="muted tasks-modal__hint">
              Leave the value empty to clear the field. Other fields stay as they are.
            </p>
          </div>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close dialog"
            title="Close dialog"
            :disabled="fieldDialogSubmitting"
            @click="closeFieldDialog"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <label class="col" style="gap: 4px">
          <span class="muted">Field</span>
          <select v-model="fieldDialogName" class="input" data-testid="bulk-field-name">
            <option v-for="name in bulkFieldNames" :key="name" :value="name">{{ bulkFieldLabels.get(name) }}</option>
          </select>
        </label>
        <label class="col" style="gap: 4px">
          <span class="muted">Value</span>
          <input
            ref="fieldValueInputRef"
            v-model="fieldDialogValue"
            class="input"
            data-testid="bulk-field-value"
            autocomplete="off"
            :placeholder="fieldDialogIsVersion ? 'e.g. 0.15.0' : 'empty clears the field'"
            :aria-invalid="fieldDialogError ? 'true' : undefined"
            :aria-describedby="fieldDialogError ? 'bulk-field-error' : undefined"
          />
          <span v-if="fieldDialogError" id="bulk-field-error" class="tasks-modal__error" role="alert">{{
            fieldDialogError
          }}</span>
        </label>
        <footer class="row tasks-modal__footer">
          <UiButton
            variant="primary"
            type="submit"
            data-testid="bulk-field-submit"
            :disabled="fieldDialogSubmitting || !fieldDialogName || !!fieldDialogError"
          >
            {{ fieldDialogSubmitting ? 'Saving…' : fieldDialogValue.trim() ? 'Set field' : 'Clear field' }}
          </UiButton>
          <UiButton variant="ghost" type="button" :disabled="fieldDialogSubmitting" @click="closeFieldDialog"
            >Cancel</UiButton
          >
        </footer>
      </form>
    </UiModal>

    <UiModal :open="sprintDialogOpen" :aria-label="sprintDialogTitle" @close="closeSprintDialog">
      <form class="col tasks-modal__form" @submit.prevent="submitSprintDialog">
        <header class="row tasks-modal__header">
          <div class="col" style="gap: 4px">
            <h2>{{ sprintDialogTitle }}</h2>
            <p class="muted tasks-modal__hint">
              Choose the sprint target for the selected task{{ sprintDialogIds.length === 1 ? '' : 's' }}.
            </p>
          </div>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close dialog"
            title="Close dialog"
            :disabled="sprintDialogSubmitting"
            @click="closeSprintDialog"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <label class="col" style="gap: 4px">
          <span class="muted">Sprint</span>
          <select class="input" v-model="sprintDialogSelection" :disabled="!sprintOptions.length">
            <option v-for="opt in sprintOptions" :key="opt.value" :value="opt.value">{{ opt.label }}</option>
          </select>
        </label>
        <p v-if="!sprintOptions.length" class="muted tasks-modal__hint">No sprints available yet. Create one first.</p>
        <label v-if="sprintDialogMode === 'add'" class="row tasks-modal__checkbox">
          <input type="checkbox" v-model="sprintDialogKeepExisting" />
          Keep existing sprint memberships
        </label>
        <label v-if="sprintDialogMode === 'add'" class="row tasks-modal__checkbox">
          <input type="checkbox" v-model="sprintDialogAllowClosed" />
          Allow assigning to closed sprints
        </label>
        <footer class="row tasks-modal__footer">
          <UiButton variant="primary" type="submit" :disabled="sprintDialogSubmitting || !sprintOptions.length">
            {{
              sprintDialogSubmitting
                ? sprintDialogMode === 'add'
                  ? 'Assigning…'
                  : 'Removing…'
                : sprintDialogMode === 'add'
                  ? 'Assign to sprint'
                  : 'Remove from sprint'
            }}
          </UiButton>
          <UiButton variant="ghost" type="button" :disabled="sprintDialogSubmitting" @click="closeSprintDialog"
            >Cancel</UiButton
          >
        </footer>
      </form>
    </UiModal>

    <UiModal :open="releaseDialog.open" :aria-label="releaseDialogTitle" @close="closeReleaseDialog">
      <form class="col tasks-modal__form" @submit.prevent="submitReleaseDialog">
        <header class="row tasks-modal__header">
          <div class="col" style="gap: 4px">
            <h2>{{ releaseDialogTitle }}</h2>
            <p class="muted tasks-modal__hint">
              {{
                releaseDialog.mode === 'add'
                  ? 'The tasks keep the releases they are already in.'
                  : 'The tasks stay in their other releases.'
              }}
            </p>
          </div>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close dialog"
            title="Close dialog"
            :disabled="releaseDialog.submitting"
            @click="closeReleaseDialog"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <label class="col" style="gap: 4px">
          <span class="muted">Release</span>
          <select class="input" v-model="releaseDialog.selection" :disabled="!releaseList.length">
            <option v-for="release in releaseList" :key="release.id" :value="String(release.id)">
              {{ releaseLookup[release.id]?.label }}
            </option>
          </select>
        </label>
        <footer class="row tasks-modal__footer">
          <UiButton variant="primary" type="submit" :disabled="releaseDialog.submitting || !releaseDialog.selection">
            {{
              releaseDialog.submitting
                ? 'Saving…'
                : releaseDialog.mode === 'add'
                  ? 'Add to release'
                  : 'Remove from release'
            }}
          </UiButton>
          <UiButton variant="ghost" type="button" :disabled="releaseDialog.submitting" @click="closeReleaseDialog"
            >Cancel</UiButton
          >
        </footer>
      </form>
    </UiModal>

    <UiModal :open="deleteDialogOpen" :aria-label="deleteDialogTitle" @close="closeDeleteDialog">
      <div class="col tasks-modal__form">
        <header class="row tasks-modal__header">
          <div class="col" style="gap: 4px">
            <h2>{{ deleteDialogTitle }}</h2>
            <p v-if="!deleteDialogHard" class="muted tasks-modal__hint">
              Deleted tasks move to the trash. Restore them any time from the Deleted filter.
            </p>
            <p v-else class="muted tasks-modal__hint tasks-modal__hint--danger">
              This permanently removes the task and its history. This cannot be undone.
            </p>
          </div>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close dialog"
            title="Close dialog"
            :disabled="deleteDialogSubmitting"
            @click="closeDeleteDialog"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <p v-if="!deleteDialogHard">
          Are you sure you want to delete the selected task{{ deleteDialogIds.length === 1 ? '' : 's' }}?
        </p>
        <div v-else class="col" style="gap: 8px">
          <p>
            Permanently delete the selected task{{ deleteDialogIds.length === 1 ? '' : 's' }}? Attached repository files
            are kept; managed attachment blobs that are still referenced elsewhere are retained.
          </p>
          <label class="row tasks-modal__checkbox">
            <input type="checkbox" v-model="deleteDialogConfirmed" />
            I understand this cannot be undone
          </label>
        </div>
        <footer class="row tasks-modal__footer">
          <UiButton
            variant="danger"
            type="button"
            :disabled="deleteDialogSubmitting || (deleteDialogHard && !deleteDialogConfirmed)"
            @click="submitDeleteDialog"
          >
            {{ deleteDialogSubmitting ? 'Deleting…' : deleteDialogHard ? 'Delete permanently' : 'Delete' }}
          </UiButton>
          <UiButton variant="ghost" type="button" :disabled="deleteDialogSubmitting" @click="closeDeleteDialog"
            >Cancel</UiButton
          >
        </footer>
      </div>
    </UiModal>
  </section>
</template>

<script setup lang="ts">
import { OVERLAY_QUERY_KEYS, overlayQuery } from '../utils/overlayQuery'
import { errorMessage } from '../utils/errors'
import PageHeader from '../components/PageHeader.vue'
import {
  computed,
  nextTick,
  onMounted,
  onUnmounted,
  reactive,
  ref,
  shallowRef,
  watch,
  type ComponentPublicInstance,
} from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { api } from '../api/client'
import type { AgentProfileInfo, SprintAssignmentRequest, TaskDTO } from '../api/types'
import AssigneePicker from '../components/AssigneePicker.vue'
import ColumnsMenu from '../components/ColumnsMenu.vue'
import FilterBar from '../components/FilterBar.vue'
import IconGlyph from '../components/IconGlyph.vue'
import TaskTable from '../components/TaskTable.vue'
import { showToast } from '../components/toast'
import UiButton from '../components/UiButton.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiLoader from '../components/UiLoader.vue'
import UiModal from '../components/UiModal.vue'
import UiPagination from '../components/UiPagination.vue'
import { useActivity } from '../composables/useActivity'
import { BUILTIN_COLUMNS, useColumns, provideColumnStore, type BuiltinColKey } from '../composables/useColumns'
import { ALL_PROJECTS_LAYOUT } from '../composables/useBoardLayout'
import { useConfig } from '../composables/useConfig'
import { useFilterOptions } from '../composables/useFilterOptions'
import { buildServerFilter } from '../composables/useFilterBuilder'
import { useProjects } from '../composables/useProjects'
import { useSprintFormatting } from '../composables/useSprintFormatting'
import { useSprintFilterOptions, useSprints } from '../composables/useSprints'
import { releaseLabel, useReleaseFilterOptions, useReleases } from '../composables/useReleases'
import { useSse } from '../composables/useSse'
import { useTaskPanelController } from '../composables/useTaskPanelController'
import { useTaskStore, type TaskQueryHandle } from '../composables/useTaskStore'
import type { ColKey } from '../composables/useColumns'
import { useListKeyNavigation } from '../composables/useListKeyNavigation'
import { colKeyToSortBy, normalizeSortBy, normalizeSortOrder, sortByToColKey } from '../utils/taskSort'
import { onPreferencesChanged, readTasksPageSizePreference } from '../utils/preferences'
import { fieldLabels, isDeletedTask, projectOf, titleCase } from '../utils/text'
import { storageGet, storageGetJson, storageRemove, storageSet, storageSetJson } from '../utils/storage'
import { toDateKey } from '../utils/date'
import { withCustomField } from '../utils/customFields'
import { versionValueError } from '../utils/versions'

const router = useRouter()
const store = useTaskStore()
// DEV-65: the page reads its keyed query handle instead of the shared flat
// surface, so simultaneous consumers cannot overwrite each other's results.
const tasksQuery = shallowRef<TaskQueryHandle | null>(null)
let activeQueryHandle: TaskQueryHandle | null = null
function adoptQuery(handle: TaskQueryHandle) {
  if (activeQueryHandle?.key === handle.key) return
  // DEV-1363: the query is the shown page, and bulk actions act on its rows
  // only: a selection does not follow the user to another page.
  const nextIds = new Set(handle.ids.value)
  if (selectedIds.value.some((id) => !nextIds.has(id))) {
    selectedIds.value = selectedIds.value.filter((id) => nextIds.has(id))
  }
  activeQueryHandle?.release()
  activeQueryHandle = handle
  handle.retain()
  tasksQuery.value = handle
}
// A newly adopted key with no snapshot whose refresh has not started yet
// (queued behind a prior hydration). Rows ALWAYS come from the adopted
// handle — the previous key's rows are never rendered under a new filter;
// the pending state shows an explicit loader instead of a false empty state.
const pendingNewQuery = computed(() => {
  const query = tasksQuery.value
  return !!query && !query.hasSnapshot.value && query.status.value === 'idle'
})
const loading = computed(() => tasksQuery.value?.status.value === 'loading' || pendingNewQuery.value)
const error = computed(() => tasksQuery.value?.error.value ?? null)
// DEV-197: an invalid /regex/ in the search is the user's to fix, not a load
// failure to retry; show just the server's explanation.
const searchError = computed(() => {
  const match = /(Invalid search pattern .*|Search pattern is too long.*)$/.exec(error.value ?? '')
  return match ? match[1] : null
})
const { openTaskPanel } = useTaskPanelController()

const MAX_PAGE_LIMIT = 200
const pageLimit = ref(readTasksPageSizePreference())
const pageOffset = ref(0)

function queryString(value: unknown): string {
  if (Array.isArray(value)) return String(value[0] ?? '')
  return value === undefined || value === null ? '' : String(value)
}

function queryInt(value: unknown, fallback: number): number {
  const parsed = Number.parseInt(queryString(value), 10)
  return Number.isFinite(parsed) ? parsed : fallback
}

function clampPageLimit(value: number): number {
  const fallback = readTasksPageSizePreference()
  const normalized = Number.isFinite(value) ? Math.floor(value) : fallback
  return Math.min(MAX_PAGE_LIMIT, Math.max(1, normalized))
}

// A huge URL offset stays a plain decimal (`1e+24` is not a number to the
// API); the clamp against the server's total then loads the last page.
function clampOffset(value: number): number {
  const normalized = Number.isFinite(value) ? Math.floor(value) : 0
  return Math.min(Number.MAX_SAFE_INTEGER, Math.max(0, normalized))
}

const { add: addActivity, markTaskTouch, removeTaskTouch, touches: activityTouches } = useActivity()

const route = useRoute()
const {
  statuses,
  priorities,
  types,
  refresh: refreshConfig,
  customFields: declaredCustomFields,
  offeredCustomFields: availableCustomFields,
  scope: configScope,
  tags: configuredTags,
  members,
  versionFields,
} = useConfig()

const { sprints, loading: sprintsLoading, refresh: refreshSprints, active: activeSprints } = useSprints()
const { sprintLookup } = useSprintFormatting(sprints)
const sprintFilterOptions = useSprintFilterOptions(sprints)
const { releases: releaseList, refresh: refreshReleases } = useReleases()
const releaseFilterOptions = useReleaseFilterOptions(releaseList)
const releaseLookup = computed(() =>
  Object.fromEntries(
    releaseList.value.map((release) => [release.id, { label: releaseLabel(release), state: release.state }]),
  ),
)
const sprintSelection = ref('active')
const allowClosedSprint = ref(false)
const sprintOptions = computed(() => {
  const options: Array<{ value: string; label: string }> = []
  const activeList = activeSprints.value
  const activeLabel = (() => {
    if (!activeList.length) return 'Auto (requires an active sprint)'
    if (activeList.length === 1) {
      const sprint = activeList[0]
      if (sprint) {
        const name = sprint.label || sprint.display_name || `Sprint ${sprint.id}`
        return `Auto (active: #${sprint.id} ${name})`
      }
    }
    return 'Auto (multiple active sprints – specify one)'
  })()
  options.push({ value: 'active', label: activeLabel })
  options.push({ value: 'next', label: 'Next sprint' })
  options.push({ value: 'previous', label: 'Previous sprint' })
  const sorted = [...sprints.value].sort((a, b) => a.id - b.id)
  sorted.forEach((item) => {
    const name = item.label || item.display_name || `Sprint ${item.id}`
    const state = titleCase(item.state)
    options.push({ value: String(item.id), label: `#${item.id} ${name} (${state})` })
  })
  return options
})
const hasSprints = computed(() => sprints.value.length > 0)

watch(
  () => sprintOptions.value,
  (options) => {
    if (!options.some((opt) => opt.value === sprintSelection.value)) {
      sprintSelection.value = options[0]?.value ?? 'active'
    }
  },
  { immediate: true },
)

const filter = ref<Record<string, string>>({})
const filterBarRef = ref<{ clear?: () => void } | null>(null)

// The task list also offers a Releases column (DEV-393), and a Project column on all projects (DEV-1404).
const columnsStore = useColumns({
  builtinColumns: BUILTIN_COLUMNS.flatMap((key): BuiltinColKey[] => (key === 'sprints' ? [key, 'releases'] : [key])),
  allProjectsColumns: ['project'],
})
provideColumnStore(columnsStore)
const columnsMenuOpen = ref(false)
const fieldOptions = columnsStore.fieldOptions
const isColumnVisible = (key: string) => columnsStore.isVisible(key)
const setColumnVisible = (key: string, event: Event) => columnsStore.toggleColumn(key, event)
function resetColumns() {
  columnsStore.resetColumns()
}

watch(
  availableCustomFields,
  (keys) => {
    columnsStore.setCustomFieldKeys(keys)
  },
  { immediate: true },
)

// The store's project key is owned by TaskTable (which resolves the concrete
// project from the filter or the shown tasks), so the page must not override it.

const hasFilters = computed(() =>
  Object.entries(filter.value).some(([key, value]) => key !== 'order' && key !== 'sort_by' && !!value),
)

// ---------------------------------------------------------------------------
// Sort ownership (DEV-57): the page owns the sort as part of the query so the
// server orders globally before pagination and exports reuse the same order.
// ---------------------------------------------------------------------------

const SORT_STORAGE_KEY = 'lotar.tasks.sort'

function sortStorageKey(project: string) {
  return project ? `${SORT_STORAGE_KEY}::${project}` : SORT_STORAGE_KEY
}

function readSavedSort(project: string): { sort_by: string; order: 'asc' | 'desc' } {
  const stored = storageGetJson(sortStorageKey(project)) as { sort_by?: unknown; order?: unknown } | null
  const sortBy = stored ? normalizeSortBy(stored.sort_by) : null
  return {
    sort_by: sortBy ?? '',
    order: stored ? normalizeSortOrder(stored.order) : 'desc',
  }
}

function persistSort(project: string, sortBy: string, order: 'asc' | 'desc') {
  storageSetJson(sortStorageKey(project), { sort_by: sortBy, order })
}

const tableSort = computed<{ key: ColKey | null; dir: 'asc' | 'desc' }>(() => {
  const sortBy = normalizeSortBy(filter.value.sort_by) ?? 'modified'
  return { key: sortByToColKey(sortBy), dir: normalizeSortOrder(filter.value.order) }
})

function sortSnapshot(value: Record<string, string>) {
  return JSON.stringify([normalizeSortBy(value.sort_by) ?? '', normalizeSortOrder(value.order)])
}

function applySortToFilter(sortBy: string, order: 'asc' | 'desc') {
  const next = { ...filter.value }
  if (sortBy) next.sort_by = sortBy
  else delete next.sort_by
  next.order = order
  if (sortSnapshot(next) === sortSnapshot(filter.value)) return
  filter.value = next
  // Best match only means something while searching, so it is never the
  // remembered sort for the next visit.
  if (normalizeSortBy(sortBy) !== 'relevance') persistSort(filter.value.project || '', sortBy, order)
}

// DEV-167: order the current search by relevance, or go back to the saved sort.
const hasTextSearch = computed(() => !!(filter.value.q ?? '').trim())
// DEV-198: j / k move through the task rows; Enter opens the focused one.
useListKeyNavigation('[data-task-row]')
const bestMatch = computed(() => normalizeSortBy(filter.value.sort_by) === 'relevance')
function restoreSavedSort() {
  const saved = readSavedSort(filter.value.project || '')
  applySortToFilter(saved.sort_by, saved.order)
}
function toggleBestMatch() {
  if (bestMatch.value) restoreSavedSort()
  else applySortToFilter('relevance', 'desc')
}
watch(hasTextSearch, (searching) => {
  if (!searching && bestMatch.value) restoreSavedSort()
})

function onTableSort(next: { key: ColKey | null; dir: 'asc' | 'desc' }) {
  const sortBy = next.key ? colKeyToSortBy(next.key) : null
  applySortToFilter(sortBy ?? '', next.dir)
}

/** Reload the project-specific saved sort (or the default) on project switch. */
function reloadSavedSort(project: string) {
  const saved = readSavedSort(project)
  const next = { ...filter.value }
  if (saved.sort_by) next.sort_by = saved.sort_by
  else delete next.sort_by
  next.order = saved.order
  // Raw key comparison (not the normalized snapshot): the default `desc`
  // must become explicit so the query always carries a concrete order.
  if (next.sort_by === (filter.value.sort_by ?? '') && next.order === filter.value.order) return
  filter.value = next
}

watch(
  () => filter.value.project,
  (project, previous) => {
    if (project === previous) return
    // The FilterBar auto-selects the lone project on load ('' -> X); an
    // explicit sort (e.g. from the URL) must survive that transition. Real
    // project switches, and any narrowing onto a project with a stored sort,
    // reload that scope's saved sort.
    if (previous === undefined || previous === '') {
      if (!readSavedSort(project || '').sort_by) return
    }
    reloadSavedSort(project || '')
  },
)

// Server-side sorting is authoritative: the hydrate carries sort_by/order and
// the store's order ledger preserves the response order across SSE upserts.
// The page never re-sorts client-side, so mixed-offset timestamps and the
// server's timezone-sensitive date handling can never diverge from what the
// user sees — and the CSV export, produced from the same query, matches.
const queryTasks = computed<TaskDTO[]>(() => tasksQuery.value?.tasks.value ?? [])
const filterOptions = useFilterOptions(
  () => queryTasks.value,
  () => filter.value.project || '',
  {
    scope: () => configScope.value,
    tags: () => configuredTags.value,
    members: () => members.value,
    versionFields: () => versionFields.value,
  },
)
// DEV-1363: the query is the shown page (`limit`/`offset` on the server).
const shownTasks = computed(() => {
  const ranks = tasksQuery.value?.ranks.value
  const items = queryTasks.value
  return ranks && ranks.size
    ? [...items].sort((a, b) => {
        const ra = ranks.get(a.id) ?? Number.MAX_SAFE_INTEGER
        const rb = ranks.get(b.id) ?? Number.MAX_SAFE_INTEGER
        return ra - rb
      })
    : items
})
const shownCount = computed(() => shownTasks.value.length)
const totalCount = computed(() => tasksQuery.value?.total.value ?? 0)
const pageStart = computed(() => (totalCount.value > 0 ? pageOffset.value + 1 : 0))
const pageEnd = computed(() => Math.min(pageOffset.value + shownCount.value, totalCount.value))
const hasTasks = computed(() => shownCount.value > 0)
const totalPages = computed(() => Math.max(1, Math.ceil(totalCount.value / pageLimit.value)))

function cancelPendingFilterApply() {
  // Explicit pagination wins over a pending debounced re-apply: the route
  // watcher re-applies the CURRENT filter after the offset syncs, so dropping
  // the stale snapshot only prevents it from resetting the offset afterwards.
  if (debounceTimer) {
    clearTimeout(debounceTimer)
    debounceTimer = null
  }
}

async function goToPage(page: number) {
  const clamped = Math.max(1, Math.min(page, totalPages.value))
  cancelPendingFilterApply()
  await applyFilter(filter.value, 'push', { offset: (clamped - 1) * pageLimit.value })
}

function onFilterUpdate(v: Record<string, string>) {
  filter.value = v
}
function resetFilters() {
  storageRemove(sortStorageKey(filter.value.project || ''))
  filter.value = {}
  selectedIds.value = []
  filterBarRef.value?.clear?.()
}
function clearFilters() {
  resetFilters()
}

type NavMode = 'push' | 'replace' | 'none'

type PagingUpdate = {
  offset?: number
  resetOffset?: boolean
}

let filterGeneration = 0
let hydrateQueue: Promise<void> = Promise.resolve()
const loadedFilterGeneration = ref(-1)
// A background refresh of the loaded filter keeps its rows and the selection
// on them; only a new filter waits for its rows (DEV-484).
const selectionReady = computed(() => loadedFilterGeneration.value === filterGeneration && !error.value)

async function applyFilter(raw: Record<string, string>, nav: NavMode = 'push', paging: PagingUpdate = {}) {
  const request = ++filterGeneration
  loadedFilterGeneration.value = -1
  if (disposed) return
  lastFilterJson = filterJson(raw)
  const onTasksRoute = router.currentRoute.value.path === '/'
  if (!onTasksRoute || leaving) return

  if (paging.resetOffset) {
    pageOffset.value = 0
  }
  if (paging.offset !== undefined) {
    pageOffset.value = clampOffset(paging.offset)
  }

  const q = { ...raw }
  const { serverFilter: builtFilter, normalized: qnorm, extras: extraQuery } = buildServerFilter(q, '')
  if (qnorm.project) builtFilter.project = qnorm.project
  const nextQuery: Record<string, string> = { ...extraQuery, ...qnorm, ...overlayQuery(route.query) }
  if (pageOffset.value > 0) {
    nextQuery.offset = String(pageOffset.value)
  }

  if (disposed) return
  // DEV-1363: switch to the new page's query together with the offset, so the
  // range above never labels the previous page's rows while config loads.
  adoptQuery(store.getQuery(builtFilter, { window: { offset: pageOffset.value, limit: pageLimit.value } }))

  if (nav === 'replace') {
    suppressRouteSync = true
    try {
      if (!disposed) await router.replace({ path: '/', query: nextQuery })
    } finally {
      suppressRouteSync = false
    }
  } else if (nav === 'push') {
    suppressRouteSync = true
    try {
      if (!disposed) await router.push({ path: '/', query: nextQuery })
    } finally {
      suppressRouteSync = false
    }
  }

  const serverFilter = builtFilter

  if (disposed || request !== filterGeneration) return
  await refreshConfig(serverFilter.project)
  if (disposed || request !== filterGeneration) return
  // DEV-65: the keyed query for this server filter was adopted above. The
  // store rejects stale completions per query; the queue below still
  // serializes our own hydrations so an older query cannot replace a newer
  // result after selection is enabled.
  hydrateQueue = hydrateQueue
    .catch(() => {})
    .then(async () => {
      if (disposed || request !== filterGeneration) return
      await activeQueryHandle?.refresh()
    })
  await hydrateQueue
  if (disposed || request !== filterGeneration) return
  if (error.value) return
  loadedFilterGeneration.value = request
  await reconcileOffset(raw)
}

// An offset past the end (a URL `offset=`, or rows that left the filter on a
// live update) loads the last page; no rows at all load page 1 (DEV-1363).
async function reconcileOffset(raw: Record<string, string>) {
  const total = totalCount.value
  if (pageOffset.value === 0 || pageOffset.value < total) return
  const lastOffset = total > 0 ? Math.floor((total - 1) / pageLimit.value) * pageLimit.value : 0
  await applyFilter(raw, 'replace', { offset: lastOffset })
}

async function retry() {
  await applyFilter(filter.value, 'none')
}

const view = (id: string) => openTask(id)

// -- CSV export of the current display query --------------------------------

function currentServerFilter() {
  const q = { ...filter.value }
  const { serverFilter } = buildServerFilter(q, '')
  if (q.project) serverFilter.project = q.project
  return serverFilter
}

const exportBusy = ref(false)
const exportDisabled = computed(() => loading.value || !!error.value || !selectionReady.value || exportBusy.value)

async function exportCsv() {
  if (exportDisabled.value) return
  exportBusy.value = true
  try {
    const response = await api.exportTasks(currentServerFilter())
    if (!response.ok) {
      let message = `Export failed (${response.status})`
      try {
        const body = await response.json()
        message = body?.error?.message || message
      } catch {
        // non-JSON error body
      }
      showToast(message)
      return
    }
    const blob = await response.blob()
    const url = URL.createObjectURL(blob)
    const anchor = document.createElement('a')
    anchor.href = url
    anchor.download = `lotar-tasks-${toDateKey(new Date())}.csv`
    document.body.appendChild(anchor)
    anchor.click()
    anchor.remove()
    // The browser consumes the blob asynchronously once the click resolves;
    // revoking immediately can cancel the in-flight download.
    window.setTimeout(() => URL.revokeObjectURL(url), 60_000)
  } catch (e: unknown) {
    showToast(errorMessage(e) || 'Export failed')
  } finally {
    exportBusy.value = false
  }
}

/** DEV-92: block quick edits on trash rows (server rejects them too). */
function deletedTaskGuard(id: string): boolean {
  if (isDeletedTask(store._map.value.get(id))) {
    showToast('Restore the task before editing it')
    return true
  }
  return false
}

async function onUpdateTitle(payload: { id: string; title: string }) {
  const { id, title } = payload
  if (deletedTaskGuard(id)) return
  try {
    const updated = await api.updateTask(id, { title })
    store.upsert(updated)
    showToast('Title updated')
  } catch (e: unknown) {
    showToast(errorMessage(e) || 'Failed to update title')
  }
}

async function onUpdateTags(payload: { id: string; tags: string[] }) {
  const { id, tags } = payload
  if (deletedTaskGuard(id)) return
  try {
    const updated = await api.updateTask(id, { tags })
    store.upsert(updated)
    showToast('Tags updated')
  } catch (e: unknown) {
    showToast(errorMessage(e) || 'Failed to update tags')
  }
}

async function onQuickStatus(payload: { id: string; status: string }) {
  const { id, status } = payload
  if (deletedTaskGuard(id)) return
  try {
    const updated = await api.setStatus(id, status)
    store.upsert(updated)
    showToast('Status updated')
  } catch (e: unknown) {
    showToast(errorMessage(e) || 'Failed to update status')
  }
}

// Selection and bulk dialogs
const bulk = ref(false)
const selectedIds = ref<string[]>([])

const showBulkMenu = ref(false)
type BulkMenuAction =
  'assign' | 'unassign' | 'set-field' | 'sprint-add' | 'sprint-remove' | 'release-add' | 'release-remove' | 'delete'
type BulkMenuButtonRef = HTMLElement | (ComponentPublicInstance & { $el: HTMLElement })
const bulkMenuButton = ref<BulkMenuButtonRef | null>(null)
const bulkMenuPopover = ref<HTMLElement | null>(null)

const scopedSelection = computed(() => {
  if (!selectionReady.value) return []
  // DEV-65: scope selection to the keyed query membership (the server's
  // filtered set) instead of re-deriving a project-only predicate client-side.
  const ids = new Set(queryTasks.value.map((task) => task.id))
  return selectedIds.value.filter((id) => ids.has(id))
})
const disableBulkActions = computed(() => !scopedSelection.value.length)
const disableSprintActions = computed(() => disableBulkActions.value || sprintsLoading.value || !hasSprints.value)
const disableReleaseActions = computed(() => disableBulkActions.value || !releaseList.value.length)

function toggleBulkMode() {
  bulk.value = !bulk.value
}

function toggleBulkMenu() {
  if (disableBulkActions.value) return
  showBulkMenu.value = !showBulkMenu.value
}

function closeBulkMenu() {
  showBulkMenu.value = false
}

function handleBulkAction(action: BulkMenuAction) {
  closeBulkMenu()
  switch (action) {
    case 'assign':
      openBulkAssign()
      break
    case 'unassign':
      bulkUnassign()
      break
    case 'set-field':
      openFieldDialog()
      break
    case 'sprint-add':
      openBulkSprintAdd()
      break
    case 'sprint-remove':
      openBulkSprintRemove()
      break
    case 'release-add':
      openReleaseDialog(scopedSelection.value, 'add')
      break
    case 'release-remove':
      openReleaseDialog(scopedSelection.value, 'remove')
      break
    case 'delete':
      openBulkDelete()
      break
  }
}

function setSelectedIds(value: string[]) {
  if (!selectionReady.value) {
    // Rows of a list that is still loading cannot be selected. Hand the table
    // a fresh copy so a box ticked meanwhile visibly clears instead of
    // looking selected (DEV-243).
    selectedIds.value = [...selectedIds.value]
    return
  }
  const allowed = new Set([...selectedIds.value, ...shownTasks.value.map((task) => task.id)])
  selectedIds.value = Array.isArray(value) ? [...new Set(value)].filter((id) => allowed.has(id)) : []
}

const ASSIGNEE_STORAGE_KEY = 'lotar.tasks.assign.last'
const lastAssignee = ref('')
{
  const stored = storageGet(ASSIGNEE_STORAGE_KEY)
  if (stored) lastAssignee.value = stored
}

const assignDialogOpen = ref(false)
const assignDialogSubmitting = ref(false)
const assignDialogIds = ref<string[]>([])
const assignDialogMode = ref<'single' | 'bulk'>('bulk')
const assignInputValue = ref('')
const assignPickerRef = ref<InstanceType<typeof AssigneePicker> | null>(null)
const assignProfiles = ref<AgentProfileInfo[]>([])
const assignWhoami = ref('')
const assignTaskPeople = ref<string[]>([])
const assignPeople = computed(() =>
  [...new Set([...members.value, ...assignTaskPeople.value])].filter((name) => name && name !== '*'),
)

// The picker's people and agents; one that fails to load leaves its group empty.
async function loadAssignDirectory() {
  const scope = configScope.value || undefined
  const [profiles, identity, values] = await Promise.allSettled([
    (async () => api.listAgentProfiles(scope))(),
    (async () => api.whoami())(),
    (async () => api.taskValues(scope))(),
  ])
  assignProfiles.value = profiles.status === 'fulfilled' ? (profiles.value?.profiles ?? []) : []
  assignWhoami.value =
    identity.status === 'fulfilled' && typeof identity.value === 'string' ? identity.value.trim() : ''
  assignTaskPeople.value = values.status === 'fulfilled' ? (values.value?.people ?? []) : []
  if (!assignInputValue.value && assignWhoami.value) assignInputValue.value = assignWhoami.value
}

const assignDialogCount = computed(() => assignDialogIds.value.length)
const assignDialogTitle = computed(() =>
  assignDialogMode.value === 'single'
    ? 'Assign task'
    : `Assign ${assignDialogCount.value} task${assignDialogCount.value === 1 ? '' : 's'}`,
)

function openAssignDialog(ids: string[], mode: 'single' | 'bulk') {
  if (assignDialogSubmitting.value) return
  const unique = Array.from(new Set(ids))
  if (!unique.length) {
    showToast('Select at least one task first')
    return
  }
  assignDialogIds.value = unique
  assignDialogMode.value = mode
  assignInputValue.value = lastAssignee.value
  assignDialogOpen.value = true
  void loadAssignDirectory()
  nextTick(() => assignPickerRef.value?.focus())
}

function closeAssignDialog(force?: boolean | Event) {
  const forced = force === true
  if (assignDialogSubmitting.value && !forced) return
  assignDialogOpen.value = false
  assignDialogIds.value = []
}

async function applyAssignment(ids: string[], assignee: string) {
  const scope = filterGeneration
  const unique = Array.from(new Set(ids))
  const failures: Array<{ id: string; error: unknown }> = []
  let success = 0
  for (const id of unique) {
    // DEV-102: assigning the exact current assignee is a client-side no-op
    // — no request, no upsert. Exact trimmed-string equality only:
    // "@me"/agent aliases are never resolved or strip-@ compared here, so
    // an unresolved identity (e.g. "@me" vs the stored user) defers to the
    // server's durable no-op handling instead of being silenced.
    const current = store._map.value.get(id)
    if (current && (current.assignee ?? '').trim() === assignee.trim()) {
      continue
    }
    try {
      const updated = await api.updateTask(id, { assignee })
      if (scope === filterGeneration) store.upsert(updated)
      success += 1
    } catch (error) {
      failures.push({ id, error })
    }
  }
  return { success, failures }
}

async function submitAssignDialog() {
  if (assignDialogSubmitting.value || !assignDialogOpen.value || !assignDialogIds.value.length) return
  const input = (assignInputValue.value || '').trim()
  if (!input) {
    showToast('Choose an assignee')
    return
  }
  assignDialogSubmitting.value = true
  try {
    const { success, failures } = await applyAssignment(assignDialogIds.value, input)
    if (success) {
      const message =
        assignDialogMode.value === 'single'
          ? `Task assigned to ${input}`
          : `Assigned ${success} task${success === 1 ? '' : 's'} to ${input}`
      showToast(message)
    }
    if (failures.length) {
      showToast(`Failed to assign ${failures.length} task${failures.length === 1 ? '' : 's'}`)
      console.error('Assignment errors', failures)
    }
    lastAssignee.value = input
    {
      storageSet(ASSIGNEE_STORAGE_KEY, input)
    }
    closeAssignDialog(true)
  } finally {
    assignDialogSubmitting.value = false
  }
}

function openSingleAssign(id: string) {
  openAssignDialog([id], 'single')
}

function openBulkAssign() {
  openAssignDialog(scopedSelection.value, 'bulk')
}

async function unassignTasks(ids: string[]) {
  const scope = filterGeneration
  const unique = Array.from(new Set(ids))
  const failures: Array<{ id: string; error: unknown }> = []
  let success = 0
  for (const id of unique) {
    // DEV-102: unassigning a task with no current assignee is a no-op.
    const current = store._map.value.get(id)
    if (current && !(current.assignee ?? '').trim()) {
      continue
    }
    try {
      const updated = await api.updateTask(id, { assignee: '' })
      if (scope === filterGeneration) store.upsert(updated)
      success += 1
    } catch (error) {
      failures.push({ id, error })
    }
  }
  if (success) {
    showToast(`Unassigned ${success} task${success === 1 ? '' : 's'}`)
  }
  if (failures.length) {
    showToast(`Failed to unassign ${failures.length} task${failures.length === 1 ? '' : 's'}`)
    console.error('Unassign errors', failures)
  }
}

async function unassignOne(id: string) {
  await unassignTasks([id])
}

async function bulkUnassign() {
  if (!scopedSelection.value.length) {
    showToast('Select at least one task first')
    return
  }
  await unassignTasks(scopedSelection.value)
}

// -- Bulk set a custom field (DEV-394) --------------------------------------
// Only names the server accepts: any name under the wildcard, else the declared ones.
const bulkFieldNames = computed(() =>
  declaredCustomFields.value.includes('*')
    ? availableCustomFields.value
    : declaredCustomFields.value.filter((name) => name !== '*'),
)
const bulkFieldLabels = computed(() => fieldLabels(bulkFieldNames.value))
const fieldDialogOpen = ref(false)
const fieldDialogSubmitting = ref(false)
const fieldDialogIds = ref<string[]>([])
const fieldDialogName = ref('')
const fieldDialogValue = ref('')
const fieldValueInputRef = ref<HTMLInputElement | null>(null)
const fieldDialogTitle = computed(() => {
  const count = fieldDialogIds.value.length
  return `Set a field on ${count} task${count === 1 ? '' : 's'}`
})
const fieldDialogIsVersion = computed(() =>
  versionFields.value.some((name) => name.toLowerCase() === fieldDialogName.value.toLowerCase()),
)
const fieldDialogError = computed(() => (fieldDialogIsVersion.value ? versionValueError(fieldDialogValue.value) : null))

function openFieldDialog() {
  if (fieldDialogSubmitting.value) return
  if (!scopedSelection.value.length) {
    showToast('Select at least one task first')
    return
  }
  fieldDialogIds.value = [...new Set(scopedSelection.value)]
  if (!bulkFieldNames.value.includes(fieldDialogName.value)) fieldDialogName.value = bulkFieldNames.value[0] ?? ''
  fieldDialogValue.value = ''
  fieldDialogOpen.value = true
  nextTick(() => fieldValueInputRef.value?.focus())
}

function closeFieldDialog(force?: boolean | Event) {
  if (fieldDialogSubmitting.value && force !== true) return
  fieldDialogOpen.value = false
  fieldDialogIds.value = []
}

// An update's custom_fields replaces the whole map, so each task gets its own
// map with the one field changed, guarded by its `modified` (DEV-301): a task
// changed meanwhile is read again once instead of losing that change.
async function setFieldOn(id: string, name: string, value: string): Promise<TaskDTO | null> {
  for (let attempt = 0; ; attempt += 1) {
    const fresh = await api.getTask(id)
    const next = withCustomField(fresh.custom_fields, name, value)
    if (!next) return null
    try {
      return await api.updateTask(id, { custom_fields: next, expected_modified: fresh.modified })
    } catch (error) {
      if (attempt > 0 || (error as { status?: number } | null)?.status !== 409) throw error
    }
  }
}

async function submitFieldDialog() {
  if (fieldDialogSubmitting.value || !fieldDialogOpen.value || !fieldDialogName.value || fieldDialogError.value) return
  const scope = filterGeneration
  const name = fieldDialogName.value
  const value = fieldDialogValue.value.trim()
  const failures: Array<{ id: string; error: unknown }> = []
  let success = 0
  fieldDialogSubmitting.value = true
  try {
    for (const id of fieldDialogIds.value) {
      try {
        const updated = await setFieldOn(id, name, value)
        if (!updated) continue
        if (scope === filterGeneration) store.upsert(updated)
        success += 1
      } catch (error) {
        failures.push({ id, error })
      }
    }
    if (success) {
      const verb = value ? `Set ${name} to ${value} on` : `Cleared ${name} on`
      showToast(`${verb} ${success} task${success === 1 ? '' : 's'}`)
    } else if (!failures.length) {
      showToast('No task needed a change')
    }
    if (failures.length) {
      const first = errorMessage(failures[0]?.error)
      showToast(
        `Failed to update ${failures.length} task${failures.length === 1 ? '' : 's'}${first ? `: ${first}` : ''}`,
      )
      console.error('Set field errors', failures)
    }
    closeFieldDialog(true)
  } finally {
    fieldDialogSubmitting.value = false
  }
}

function parseSprintToken(token: string): number | string | undefined {
  const trimmed = (token || '').trim()
  if (!trimmed || trimmed === 'active' || trimmed === 'auto') return undefined
  if (trimmed === 'next') return 'next'
  if (trimmed === 'previous' || trimmed === 'prev') return 'previous'
  const numeric = Number(trimmed)
  if (Number.isInteger(numeric) && numeric > 0) return numeric
  return trimmed
}

async function performSprintAction(
  taskIds: string[],
  mode: 'add' | 'remove',
  options: { sprint?: string; allowClosed?: boolean; keepExisting?: boolean } = {},
) {
  if (!taskIds.length) {
    showToast('Select at least one task first')
    return
  }
  const payload: SprintAssignmentRequest = { tasks: taskIds }
  const token = options.sprint ?? sprintSelection.value
  const sprintRef = parseSprintToken(token)
  if (sprintRef !== undefined) payload.sprint = sprintRef
  if (mode === 'add' && (options.allowClosed ?? allowClosedSprint.value)) payload.allow_closed = true
  payload.cleanup_missing = true
  const keepExisting = options.keepExisting ?? false
  if (mode === 'add' && !keepExisting) payload.force_single = true
  try {
    const response = mode === 'add' ? await api.sprintAdd(payload) : await api.sprintRemove(payload)
    const changed = response.modified.length
    const replacedCount = Array.isArray(response.replaced) ? response.replaced.length : 0
    const cleanedReferences = response.integrity?.auto_cleanup?.removed_references ?? 0
    const sprintName = response.sprint_label || `Sprint #${response.sprint_id}`
    if (changed > 0) {
      const verb = mode === 'add' ? 'Added' : 'Removed'
      showToast(`${verb} ${changed} task(s) ${mode === 'add' ? 'to' : 'from'} ${sprintName}`)
    } else {
      showToast(mode === 'add' ? 'No tasks assigned' : 'No tasks removed')
    }
    const messages = Array.isArray(response.messages) ? response.messages : []
    if (messages.length) {
      messages.forEach((message) => showToast(message))
    } else if (mode === 'add' && Array.isArray(response.replaced) && response.replaced.length) {
      response.replaced.forEach((entry) => {
        if (!entry?.previous?.length) return
        const prev = entry.previous.map((id) => `#${id}`).join(', ')
        showToast(`${entry.task_id} moved from ${prev}`)
      })
    }
    const autoCleanup = response.integrity?.auto_cleanup
    if (autoCleanup?.removed_references) {
      showToast(`Automatically cleaned ${autoCleanup.removed_references} dangling sprint reference(s).`)
    }
    if (response.integrity?.missing_sprints && response.integrity.missing_sprints.length) {
      showToast(
        `Still spotting missing sprint IDs: ${response.integrity.missing_sprints.map((id) => `#${id}`).join(', ')}`,
      )
    }
    // DEV-102: reconcile only after a real change — modified tasks, sprint
    // reassignments, or integrity cleanup. A response that modified nothing
    // needs no sprint refresh and no task-list re-filter; skipping it can
    // never skip reconciliation of an actual change because every real
    // change signal above is included in the gate.
    if (changed > 0 || replacedCount > 0 || cleanedReferences > 0) {
      await refreshSprints(true)
      await applyFilter(filter.value, 'none')
    }
  } catch (e: unknown) {
    showToast(errorMessage(e) || (mode === 'add' ? 'Failed to assign to sprint' : 'Failed to remove from sprint'))
  }
}

const sprintDialogOpen = ref(false)
const sprintDialogSubmitting = ref(false)
const sprintDialogIds = ref<string[]>([])
const sprintDialogMode = ref<'add' | 'remove'>('add')
const sprintDialogSelection = ref('active')
const sprintDialogAllowClosed = ref(false)
const sprintDialogKeepExisting = ref(false)

watch(
  () => sprintSelection.value,
  (value) => {
    sprintDialogSelection.value = value
  },
  { immediate: true },
)

watch(
  () => allowClosedSprint.value,
  (value) => {
    sprintDialogAllowClosed.value = value
  },
  { immediate: true },
)

const sprintDialogTitle = computed(() =>
  sprintDialogMode.value === 'add'
    ? `Add ${sprintDialogIds.value.length} task${sprintDialogIds.value.length === 1 ? '' : 's'} to sprint`
    : `Remove ${sprintDialogIds.value.length} task${sprintDialogIds.value.length === 1 ? '' : 's'} from sprint`,
)

function openSprintDialog(ids: string[], mode: 'add' | 'remove') {
  if (sprintDialogSubmitting.value) return
  const unique = Array.from(new Set(ids))
  if (!unique.length) {
    showToast('Select at least one task first')
    return
  }
  sprintDialogIds.value = unique
  sprintDialogMode.value = mode
  sprintDialogSelection.value = sprintSelection.value
  sprintDialogAllowClosed.value = allowClosedSprint.value
  sprintDialogKeepExisting.value = false
  sprintDialogOpen.value = true
}

function closeSprintDialog(force?: boolean | Event) {
  const forced = force === true
  if (sprintDialogSubmitting.value && !forced) return
  sprintDialogOpen.value = false
  sprintDialogIds.value = []
  sprintDialogKeepExisting.value = false
}

async function submitSprintDialog() {
  if (sprintDialogSubmitting.value || !sprintDialogOpen.value || !sprintDialogIds.value.length) return
  if (!sprintOptions.value.length) {
    showToast('No sprints available yet')
    return
  }
  sprintDialogSubmitting.value = true
  try {
    await performSprintAction(sprintDialogIds.value, sprintDialogMode.value, {
      sprint: sprintDialogSelection.value,
      allowClosed: sprintDialogAllowClosed.value,
      keepExisting: sprintDialogKeepExisting.value,
    })
    sprintSelection.value = sprintDialogSelection.value
    allowClosedSprint.value = sprintDialogAllowClosed.value
    closeSprintDialog(true)
  } finally {
    sprintDialogSubmitting.value = false
  }
}

function openSingleSprintAdd(id: string) {
  openSprintDialog([id], 'add')
}

function openSingleSprintRemove(id: string) {
  openSprintDialog([id], 'remove')
}

function openBulkSprintAdd() {
  openSprintDialog(scopedSelection.value, 'add')
}

function openBulkSprintRemove() {
  openSprintDialog(scopedSelection.value, 'remove')
}

// Add to / remove from a release (DEV-393): membership is not exclusive.
const releaseDialog = reactive({
  open: false,
  submitting: false,
  mode: 'add' as 'add' | 'remove',
  ids: [] as string[],
  selection: '',
})
const releaseDialogTitle = computed(() => {
  const count = releaseDialog.ids.length
  const noun = `${count} task${count === 1 ? '' : 's'}`
  return releaseDialog.mode === 'add' ? `Add ${noun} to release` : `Remove ${noun} from release`
})

function openReleaseDialog(ids: string[], mode: 'add' | 'remove') {
  if (releaseDialog.submitting) return
  const unique = Array.from(new Set(ids))
  if (!unique.length) {
    showToast('Select at least one task first')
    return
  }
  const planned = releaseList.value.find((release) => release.state === 'planned') ?? releaseList.value[0]
  releaseDialog.ids = unique
  releaseDialog.mode = mode
  if (!releaseList.value.some((release) => String(release.id) === releaseDialog.selection)) {
    releaseDialog.selection = planned ? String(planned.id) : ''
  }
  releaseDialog.open = true
}

function closeReleaseDialog(force?: boolean | Event) {
  if (releaseDialog.submitting && force !== true) return
  releaseDialog.open = false
  releaseDialog.ids = []
}

async function submitReleaseDialog() {
  const release = Number(releaseDialog.selection)
  if (releaseDialog.submitting || !releaseDialog.ids.length || !Number.isInteger(release)) return
  releaseDialog.submitting = true
  try {
    const payload = { release, tasks: releaseDialog.ids }
    const response = releaseDialog.mode === 'add' ? await api.releaseAdd(payload) : await api.releaseRemove(payload)
    const changed = response.modified.length
    const name = releaseLookup.value[response.release_id]?.label ?? response.release_version
    if (changed) {
      const verb = releaseDialog.mode === 'add' ? 'Added' : 'Removed'
      showToast(`${verb} ${changed} task(s) ${releaseDialog.mode === 'add' ? 'to' : 'from'} ${name}`)
      await Promise.all([refreshReleases(true), applyFilter(filter.value, 'none')])
    } else {
      showToast(releaseDialog.mode === 'add' ? 'No tasks added' : 'No tasks removed')
    }
    closeReleaseDialog(true)
  } catch (e: unknown) {
    showToast(errorMessage(e) || 'Failed to update the release')
  } finally {
    releaseDialog.submitting = false
  }
}

const deleteDialogOpen = ref(false)
const deleteDialogSubmitting = ref(false)
const deleteDialogIds = ref<string[]>([])
const deleteDialogMode = ref<'single' | 'bulk'>('single')
// DEV-92: permanent deletion is offered only from a deleted context (row
// menu of a deleted task / bulk delete while the Deleted filter is active).
const deleteDialogHard = ref(false)
const deleteDialogConfirmed = ref(false)
const deletionMode = computed(() =>
  filter.value.deletion === 'deleted' ? 'deleted' : filter.value.deletion === 'all' ? 'all' : 'active',
)

const deleteDialogTitle = computed(() => {
  const noun = deleteDialogHard.value ? 'Permanently delete' : 'Delete'
  const suffix =
    deleteDialogMode.value === 'single'
      ? 'task'
      : `${deleteDialogIds.value.length} selected task${deleteDialogIds.value.length === 1 ? '' : 's'}`
  return `${noun} ${suffix}`
})

function openDeleteDialog(ids: string[], mode: 'single' | 'bulk', hard = false) {
  if (deleteDialogSubmitting.value) return
  const unique = Array.from(new Set(ids))
  if (!unique.length) {
    showToast('Select at least one task first')
    return
  }
  deleteDialogIds.value = unique
  deleteDialogMode.value = mode
  deleteDialogHard.value = hard
  deleteDialogConfirmed.value = false
  deleteDialogOpen.value = true
}

function closeDeleteDialog(force?: boolean | Event) {
  const forced = force === true
  if (deleteDialogSubmitting.value && !forced) return
  deleteDialogOpen.value = false
  deleteDialogIds.value = []
  deleteDialogConfirmed.value = false
}

function deletionProject(id: string): string | undefined {
  // The task's own prefix is stable even if the view's project filter
  // changes mid-dialog; the filter only fills in for unprefixed ids.
  return projectOf(id) || filter.value.project || undefined
}

async function deleteTasks(ids: string[], hard = false) {
  const scope = filterGeneration
  const unique = Array.from(new Set(ids))
  const failures: Array<{ id: string; error: unknown }> = []
  const warnings: string[] = []
  let success = 0
  for (const id of unique) {
    try {
      const response = await store.remove(id, { project: deletionProject(id), hard })
      success += 1
      if (Array.isArray(response?.warnings)) warnings.push(...response.warnings)
      if (scope === filterGeneration) selectedIds.value = selectedIds.value.filter((value) => value !== id)
    } catch (error) {
      failures.push({ id, error })
    }
  }
  return { success, failures, warnings }
}

async function submitDeleteDialog() {
  if (deleteDialogSubmitting.value || !deleteDialogOpen.value || !deleteDialogIds.value.length) return
  if (deleteDialogHard.value && !deleteDialogConfirmed.value) return
  deleteDialogSubmitting.value = true
  try {
    const hard = deleteDialogHard.value
    const { success, failures, warnings } = await deleteTasks(deleteDialogIds.value, hard)
    if (success) {
      showToast(
        hard
          ? `Permanently deleted ${success} task${success === 1 ? '' : 's'}`
          : `Deleted ${success} task${success === 1 ? '' : 's'} — recoverable from the Deleted filter`,
      )
      // Server-reported retention warnings (managed blobs still referenced
      // elsewhere, detected incoming relationships) — surfaced, never acted on.
      warnings.forEach((warning) => showToast(warning))
    }
    if (failures.length) {
      showToast(`Failed to delete ${failures.length} task${failures.length === 1 ? '' : 's'}`)
      console.error('Delete errors', failures)
    }
    closeDeleteDialog(true)
  } finally {
    deleteDialogSubmitting.value = false
  }
}

function openSingleDelete(id: string) {
  openDeleteDialog([id], 'single', false)
}

function openSingleDeleteForever(id: string) {
  openDeleteDialog([id], 'single', true)
}

async function restoreTask(id: string) {
  try {
    const restored = await store.restore(id, deletionProject(id))
    showToast(`Restored ${restored.id}`)
  } catch (e: unknown) {
    showToast(errorMessage(e) || 'Failed to restore task')
  }
}

function openBulkDelete() {
  openDeleteDialog(scopedSelection.value, 'bulk', deletionMode.value === 'deleted')
}

const { refresh: refreshProjects } = useProjects()

let sse: {
  es: EventSource
  close(): void
  on(event: string, handler: (e: MessageEvent) => void): void
  off(event: string, handler: (e: MessageEvent) => void): void
} | null = null
const sseUnsubscribers: Array<() => void> = []
let disposed = false
// A move to another page is underway (its page may still be loading): writing
// this page's query now would cancel that navigation (DEV-355).
let leaving = false
onBeforeRouteLeave(() => {
  leaving = true
  const stop = router.afterEach(() => {
    leaving = false
    stop()
  })
})
let suppressRouteSync = false
let suppressFilterWatch = false

// DEV-65: task data no longer refreshes through a page-local SSE loop. The
// store schedules a debounced authoritative refresh of every retained query
// (this page retains its handle in adoptQuery), so membership moves converge
// without re-running the filter/URL pipeline on every event.

/** A task_* SSE payload: the task's fields (when the API wrote it) plus who triggered it. */
type TaskEventPayload = { id?: string; title?: string; modified?: string; triggered_by?: string }

function formatActivityMessage(
  kind: 'task_created' | 'task_updated' | 'task_deleted',
  payload: TaskEventPayload | null,
) {
  const id = payload?.id
  const actor = payload?.triggered_by
  const title = payload?.title
  const label = id ? id : title ? title : 'Task'
  const actorSuffix = actor ? ` by ${actor}` : ''
  switch (kind) {
    case 'task_created':
      return `${label} created${actorSuffix}`
    case 'task_updated':
      return `${label} updated${actorSuffix}`
    case 'task_deleted':
      return `${label} deleted${actorSuffix}`
    default:
      return null
  }
}

function handleTaskEvent(kind: 'task_created' | 'task_updated' | 'task_deleted', payload: TaskEventPayload | null) {
  const id = payload?.id
  const actor = payload?.triggered_by
  const title = payload?.title
  if (id) {
    if (kind === 'task_deleted') {
      removeTaskTouch(id)
    } else {
      const touchKind = kind === 'task_created' ? 'created' : 'updated'
      markTaskTouch({ id, kind: touchKind, actor, title, time: payload?.modified })
    }
  }
  const message = formatActivityMessage(kind, payload)
  if (message) {
    const activityKind = kind === 'task_created' ? 'create' : kind === 'task_deleted' ? 'delete' : 'update'
    addActivity({ kind: activityKind, message })
  }
}

function registerSseHandlers() {
  const stream = sse
  if (!stream) return
  const kinds: Array<'task_created' | 'task_updated' | 'task_deleted'> = [
    'task_created',
    'task_updated',
    'task_deleted',
  ]
  kinds.forEach((kind) => {
    const handler = (ev: MessageEvent) => {
      if (!ev.data) return
      let payload: TaskEventPayload | null
      try {
        payload = JSON.parse(String(ev.data)) as TaskEventPayload | null
      } catch (err) {
        console.warn('Failed to parse SSE payload', err)
        return
      }
      handleTaskEvent(kind, payload)
    }
    stream.on(kind, handler)
    sseUnsubscribers.push(() => {
      if (sse) sse.off(kind, handler)
    })
  })
}
onMounted(async () => {
  pageLimit.value = clampPageLimit(readTasksPageSizePreference())
  pageOffset.value = clampOffset(queryInt(route.query.offset, 0))
  const initialFilter = Object.fromEntries(
    Object.entries(route.query)
      .filter(([key]) => key !== 'offset' && !OVERLAY_QUERY_KEYS.has(key))
      .map(([k, v]) => [k, queryString(v)]),
  )
  // An explicit ?sort_by= wins for this visit; otherwise restore the sort
  // saved for the routed project (or the global default).
  if (!normalizeSortBy(initialFilter.sort_by)) {
    const saved = readSavedSort(initialFilter.project || '')
    if (saved.sort_by) initialFilter.sort_by = saved.sort_by
    if (saved.order) initialFilter.order = saved.order
  }
  suppressFilterWatch = true
  try {
    filter.value = initialFilter
  } finally {
    suppressFilterWatch = false
  }
  // Both lists are shared with the app shell, which asks for them as the page opens (DEV-1359).
  await Promise.all([refreshProjects(), refreshSprints('recent')])
  openingApplyStarted = true
  await applyFilter(filter.value, 'replace')
  sse = useSse('/api/events', { kinds: 'task_created,task_updated,task_deleted' })
  registerSseHandlers()
})

onUnmounted(() => {
  disposed = true
  filterGeneration += 1
  if (debounceTimer) clearTimeout(debounceTimer)
  activeQueryHandle?.release()
  activeQueryHandle = null
  tasksQuery.value = null
  sseUnsubscribers.splice(0).forEach((fn) => fn())
  if (sse) sse.close()
  if (stopPreferencesListener) stopPreferencesListener()
  document.removeEventListener('click', onDocumentClickForBulkMenu)
  document.removeEventListener('keydown', onDocumentKeydownForBulkMenu)
})

function onDocumentClickForBulkMenu(event: MouseEvent) {
  if (!showBulkMenu.value) return
  const target = event.target as Node | null
  if (!target) return

  const bulkButtonEl = bulkMenuButton.value
    ? bulkMenuButton.value instanceof HTMLElement
      ? bulkMenuButton.value
      : bulkMenuButton.value.$el
    : null

  if (bulkButtonEl && bulkButtonEl.contains(target)) return
  if (bulkMenuPopover.value && bulkMenuPopover.value.contains(target)) return
  closeBulkMenu()
}

function onDocumentKeydownForBulkMenu(event: KeyboardEvent) {
  if (event.key === 'Escape') closeBulkMenu()
}

onMounted(() => {
  document.addEventListener('click', onDocumentClickForBulkMenu)
  document.addEventListener('keydown', onDocumentKeydownForBulkMenu)
})

// A selected row that leaves the shown page on a live refresh leaves the
// selection too (DEV-1363).
watch(
  () => tasksQuery.value?.ids.value,
  (ids) => {
    if (!ids || !selectionReady.value) return
    const shown = new Set(ids)
    if (selectedIds.value.some((id) => !shown.has(id))) {
      selectedIds.value = selectedIds.value.filter((id) => shown.has(id))
    }
  },
)

// A live refresh that empties the shown page moves to the last page.
watch(totalCount, () => {
  if (!selectionReady.value || loading.value) return
  reconcileOffset(filter.value).catch((err) => {
    console.warn('Failed to load the last page', err)
  })
})

watch(selectedIds, (value) => {
  if (!value.length) closeBulkMenu()
})

watch(bulk, (value) => {
  if (!value) {
    selectedIds.value = []
    closeBulkMenu()
  }
})

watch(
  // Overlay history is independent of the list query, including pending edits.
  () =>
    JSON.stringify(
      Object.entries(route.query)
        .filter(([key]) => !OVERLAY_QUERY_KEYS.has(key))
        .sort(([a], [b]) => a.localeCompare(b)),
    ),
  () => {
    if (disposed || suppressRouteSync) return
    if (debounceTimer) clearTimeout(debounceTimer)

    const query = route.query
    const nextOffset = clampOffset(queryInt(query.offset, 0))
    const nextFilter = Object.fromEntries(
      Object.entries(query)
        .filter(([key]) => key !== 'offset' && !OVERLAY_QUERY_KEYS.has(key))
        .map(([k, v]) => [k, queryString(v)]),
    )

    suppressFilterWatch = true
    try {
      pageOffset.value = nextOffset
      filter.value = nextFilter
    } finally {
      suppressFilterWatch = false
    }

    applyFilter(nextFilter, 'none').catch((err) => {
      console.warn('Failed to apply route query filter', err)
    })
  },
  { flush: 'sync' },
)

let stopPreferencesListener: null | (() => void) = null

onMounted(() => {
  stopPreferencesListener = onPreferencesChanged((key) => {
    if (key !== 'lotar.preferences.tasks.pageSize') return
    const preferredLimit = clampPageLimit(readTasksPageSizePreference())
    if (preferredLimit === pageLimit.value) return
    pageLimit.value = preferredLimit
    applyFilter(filter.value, 'replace', { resetOffset: true }).catch((err) => {
      console.warn('Failed to sync URL after page size change', err)
    })
  })
})

// Debounced fetch on any filter change; also sync URL and config
let debounceTimer: ReturnType<typeof setTimeout> | null = null
// Content signature of the filter the current page was loaded under. FilterBar
// re-emits replace the filter object even when nothing changed; without this
// guard the echo re-applies the query with resetOffset and yanks the user back
// to page 1 right after a pagination click.
let lastFilterJson = ''
// Set once the opening apply reads the filter. A change made before then
// (the default project filling in while projects still load) is part of
// opening the page: that apply replaces the URL with it.
let openingApplyStarted = false

function filterJson(value: Record<string, string>): string {
  return JSON.stringify(Object.entries(value).sort(([a], [b]) => a.localeCompare(b)))
}

watch(
  () => JSON.stringify(Object.entries(filter.value).sort(([a], [b]) => a.localeCompare(b))),
  () => {
    filterGeneration += 1
    loadedFilterGeneration.value = -1
    selectedIds.value = []
    closeBulkMenu()
    closeAssignDialog(true)
    closeSprintDialog(true)
    closeDeleteDialog(true)
  },
  { flush: 'sync' },
)

watch(
  filter,
  (q) => {
    if (suppressFilterWatch) return
    if (debounceTimer) clearTimeout(debounceTimer)
    if (filterJson(q) === lastFilterJson) return
    const snapshot = { ...q }
    debounceTimer = setTimeout(() => {
      // Opening the page applies the filter right away; the change that
      // scheduled this (the default project filling in) is then already
      // loaded. Loading it again reset the selection mid-click (DEV-243).
      if (!openingApplyStarted || filterJson(snapshot) === lastFilterJson) return
      applyFilter(snapshot, 'push', { resetOffset: true }).catch((err) => {
        console.warn('Failed to apply filter', err)
      })
    }, 150)
  },
  { deep: true, flush: 'sync' },
)

const openCreate = () => {
  openTaskPanel({
    taskId: 'new',
    initialProject: filter.value.project || null,
    onCreated: handleTaskCreated,
  })
}

const openTask = (id: string) => {
  openTaskPanel({
    taskId: id,
    onUpdated: handleTaskUpdated,
  })
}

const onEditTags = (id: string) => {
  openTaskPanel({
    taskId: id,
    focusSection: 'tags',
    onUpdated: handleTaskUpdated,
  })
}

const handleTaskCreated = (task: TaskDTO) => {
  store.upsert(task)
  applyFilter(filter.value, 'none').catch((err) => {
    console.warn('Failed to refresh after task creation', err)
  })
}

const handleTaskUpdated = (task: TaskDTO) => {
  store.upsert(task)
}
</script>

<style scoped>
.filter-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 0;
}

.refresh-error {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  border-left: 3px solid var(--color-danger);
}

.refresh-error__message {
  color: var(--color-danger-strong);
}

.tasks-toolbar-btn .tasks-toolbar-btn__label {
  white-space: nowrap;
}

.tasks-toolbar-btn--active {
  border-color: var(--color-accent);
  color: var(--color-accent-strong);
}

.tasks-toolbar-selected {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  min-height: var(--control-height);
  padding: 0 10px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  font-size: var(--text-xs, 0.75rem);
  white-space: nowrap;
}

.tasks-toolbar-selected__label {
  margin-right: 2px;
}

@media (max-width: 640px) {
  .tasks-toolbar-btn {
    padding: 0;
    width: var(--control-height);
    height: var(--control-height);
    min-width: var(--control-height);
    gap: 0;
  }

  .tasks-toolbar-btn .icon-glyph {
    font-size: 1.1rem;
  }

  .tasks-toolbar-btn .tasks-toolbar-btn__label {
    display: none;
  }

  .tasks-toolbar-selected__label {
    display: none;
  }
}

.bulk-menu-wrapper {
  position: relative;
  display: inline-flex;
  align-items: center;
  min-height: var(--control-height);
}

.menu-popover {
  position: absolute;
  top: calc(100% + var(--space-1, 0.25rem));
  margin-top: 0;
  left: 0;
  right: auto;
  z-index: var(--z-menu, 20);
}

.bulk-actions-menu {
  min-width: 220px;
  padding: 6px;
}

.menu-item {
  width: 100%;
  text-align: left;
  display: grid;
  grid-template-columns: 20px 1fr;
  gap: 10px;
  align-items: center;
  padding: 8px 10px;
  border-radius: var(--radius-sm, 0.25rem);
  background: transparent;
  border: 0;
  color: inherit;
  cursor: pointer;
  transition: background var(--duration-fast, 120ms) var(--ease-standard, ease);
}

.menu-item:hover:not(:disabled) {
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 75%, transparent);
}

.menu-item:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.menu-item.danger {
  color: var(--color-danger);
}

.tasks-modal__form {
  gap: 16px;
}

.tasks-modal__header {
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
  flex-wrap: wrap;
}

/* A long hint wraps beside the close button instead of pushing it below. */
.tasks-modal__header > .col {
  flex: 1 1 0;
  min-width: 0;
}

.tasks-modal__footer {
  gap: 8px;
  flex-wrap: wrap;
}

.tasks-modal__hint {
  font-size: var(--text-sm, 0.875rem);
}

.tasks-modal__hint--danger {
  color: var(--color-danger);
}

.tasks-modal__error {
  color: var(--color-danger);
  font-size: var(--text-sm, 0.875rem);
}

.tasks-modal__checkbox {
  gap: 8px;
  align-items: center;
}
</style>
