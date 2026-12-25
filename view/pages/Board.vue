<template>
  <section class="col" style="gap: 16px">
    <PageHeader
      clear-label="Clear filters"
      :can-clear="hasAnyFilters"
      reload-label="Refresh board"
      :reloading="loadingConfig || loadingTasks"
      @clear="clearFilters"
      @reload="refreshAll"
    >
      <template #title>
        Boards
        <span v-if="project" class="muted app-page-header__project" :title="projectLabel(project)"
          >— {{ projectName(project) }}</span
        >
      </template>
      <template #view>
        <UiButton
          class="board-columns-button responsive-action"
          type="button"
          data-testid="board-columns-button"
          aria-label="Columns"
          @click="columnsDialogOpen = true"
        >
          <IconGlyph name="columns" aria-hidden="true" />
          <span class="responsive-action__label">Columns</span>
        </UiButton>
        <ColumnsMenu
          :open="fieldsMenuOpen"
          :options="boardFieldsOptions"
          :is-visible="boardFields.isVisible"
          :set-visible="boardFields.toggleColumn"
          label="Card fields"
          @update:open="fieldsMenuOpen = $event"
          @reset="boardFields.resetColumns"
        >
          <template #trigger="{ open, toggle }">
            <UiButton
              class="board-fields-button responsive-action"
              type="button"
              aria-label="Configure card fields"
              title="Choose which fields appear on cards"
              :aria-expanded="open"
              @click="toggle"
            >
              <IconGlyph name="list" aria-hidden="true" />
              <span class="responsive-action__label">Fields</span>
            </UiButton>
          </template>
        </ColumnsMenu>
      </template>
    </PageHeader>

    <div class="filter-card">
      <FilterBar
        ref="filterBarRef"
        :statuses="statuses"
        :blocked-statuses="blockedStatuses"
        :priorities="priorities"
        :types="types"
        :sprint-options="sprintFilterOptions"
        :release-options="releaseFilterOptions"
        :tag-options="filterOptions.tags"
        :assignee-options="filterOptions.assignees"
        :custom-field-values="filterOptions.customFieldValues"
        :custom-field-options="availableCustomFields"
        :value="filterPayload"
        :show-status="false"
        :show-order="false"
        emit-project-key
        storage-key="lotar.boards.filter"
        @update:value="onFilterUpdate"
      >
        <!-- On a phone, Group by and Sort by move into the filter panel's View options (DEV-419) -->
        <template #[filterBarSlot]>
          <label class="toolbar-field">
            <span class="toolbar-field__label">Group by</span>
            <select v-model="groupBy" class="input toolbar-select" data-testid="board-groupby">
              <option value="none">None</option>
              <option v-if="!project" value="project">Project</option>
              <option value="assignee">Assignee</option>
              <option value="priority">Priority</option>
              <option value="type">Type</option>
              <option value="parent">Parent</option>
              <option v-for="name in groupByFieldNames" :key="name" :value="`field:${name}`">
                {{ groupByFieldLabels.get(name) }}
              </option>
            </select>
          </label>
          <div class="board-chips-row__sort">
            <label class="toolbar-field">
              <span class="toolbar-field__label">Sort by</span>
              <select
                :value="boardSort.effectiveKey.value"
                class="input toolbar-select"
                data-testid="board-sortby"
                @change="boardSort.setKey(($event.target as HTMLSelectElement).value as BoardSortKey)"
              >
                <option v-for="option in boardSort.options.value" :key="option.value" :value="option.value">
                  {{ option.label }}
                </option>
              </select>
            </label>
            <UiButton
              icon-only
              type="button"
              class="board-chips-row__sortdir"
              data-testid="board-sortdir"
              :disabled="!boardSort.directional.value"
              :aria-label="sortDirLabel"
              :title="sortDirLabel"
              @click="boardSort.toggleDir()"
            >
              <IconGlyph :name="boardSort.dir.value === 'asc' ? 'chevron-up' : 'chevron-down'" aria-hidden="true" />
            </UiButton>
          </div>
        </template>
      </FilterBar>
    </div>

    <div v-if="loadError && items.length" class="card refresh-error" role="alert">
      <span class="refresh-error__message">Board refresh failed: {{ loadError }}</span>
      <UiButton variant="ghost" type="button" :disabled="loadingTasks" @click="refreshBoardTasks()">Retry</UiButton>
    </div>

    <div
      v-if="!initialLoading && hiddenColumns.length"
      class="row board-hidden-note muted"
      data-testid="board-hidden-columns"
    >
      <span>
        {{ hiddenColumns.length }} {{ hiddenColumns.length === 1 ? 'column' : 'columns' }} hidden ({{
          hiddenColumns.map((col) => col.label).join(', ')
        }}) · {{ hiddenTaskCount }} {{ hiddenTaskCount === 1 ? 'task' : 'tasks' }}
      </span>
      <UiButton class="board-hidden-note__action" variant="ghost" type="button" @click="boardLayout.showAll()"
        >Show all</UiButton
      >
    </div>

    <div v-if="initialLoading" style="margin: 12px 0">
      <UiLoader>Loading board…</UiLoader>
      <p v-if="loadProgress" class="muted board-load-progress" data-testid="board-load-progress">
        <progress :value="loadProgress.loaded" :max="loadProgress.total" />
        {{ loadProgress.loaded.toLocaleString() }} of {{ loadProgress.total.toLocaleString() }} tickets
      </p>
    </div>

    <div v-else-if="loadError && !items.length" style="margin: 12px 0">
      <UiEmptyState
        title="We couldn't load board tasks"
        :description="loadError"
        primary-label="Retry"
        @primary="refreshBoardTasks()"
      />
    </div>

    <div v-else-if="!project && !loadingProjects && !projects.length">
      <UiEmptyState title="No projects yet" description="Add a task to create a project; its board shows here." />
    </div>

    <BoardCompact
      v-else-if="compactLayout"
      :columns="columns"
      :swimlanes="swimlanes"
      :paging="paging"
      :cards="cards"
      :lanes="compactLanes"
      @open="openTask"
      @actions="openCardActions"
      @create="openCreate"
    />

    <BoardGrid
      v-else
      :columns="columns"
      :swimlanes="swimlanes"
      :paging="paging"
      :cards="cards"
      :moves="moves"
      @open="openTask"
      @create="openCreate"
    />
    <BoardCardActions
      :task="cardActionsTask"
      :columns="columns"
      @close="cardActionsTask = null"
      @move="moveFromSheet"
      @open="openFromSheet"
    />
    <BoardColumnsDialog
      :open="columnsDialogOpen"
      :statuses="layoutStatuses"
      :layout="boardLayout.layout.value"
      @close="columnsDialogOpen = false"
      @apply="applyColumnsLayout"
    />
  </section>
</template>

<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import type { TaskDTO } from '../api/types'
import BoardColumnsDialog from '../components/BoardColumnsDialog.vue'
import ColumnsMenu from '../components/ColumnsMenu.vue'
import FilterBar from '../components/FilterBar.vue'
import IconGlyph from '../components/IconGlyph.vue'
import PageHeader from '../components/PageHeader.vue'
import UiButton from '../components/UiButton.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiLoader from '../components/UiLoader.vue'
import BoardCardActions from '../components/board/BoardCardActions.vue'
import BoardCompact from '../components/board/BoardCompact.vue'
import BoardGrid from '../components/board/BoardGrid.vue'
import { useBoardCardFields } from '../composables/board/useBoardCardFields'
import { useBoardColumns, type BoardColumnDescriptor } from '../composables/board/useBoardColumns'
import { useBoardCompactLanes } from '../composables/board/useBoardCompactLanes'
import { useBoardMoves } from '../composables/board/useBoardMoves'
import { useBoardPaging } from '../composables/board/useBoardPaging'
import { useBoardSwimlanes } from '../composables/board/useBoardSwimlanes'
import { useBoardTasks } from '../composables/board/useBoardTasks'
import type { BoardLayout } from '../composables/useBoardLayout'
import { useBoardSort, type BoardSortKey } from '../composables/useBoardSort'
import { useCompactLayout } from '../composables/useCompactLayout'
import { forgetFailedCompletionPolicies } from '../composables/useCompletionPolicy'
import { useConfig } from '../composables/useConfig'
import { useProjectFilterSync } from '../composables/useFilterBuilder'
import { useFilterOptions } from '../composables/useFilterOptions'
import { useListKeyNavigation } from '../composables/useListKeyNavigation'
import { useProjectNames } from '../composables/useProjectNames'
import { useProjects } from '../composables/useProjects'
import { useReleaseFilterOptions, useReleases } from '../composables/useReleases'
import { useSprintFilterOptions, useSprints } from '../composables/useSprints'
import { useTaskPanelController } from '../composables/useTaskPanelController'
import { filtersFromQuery } from '../utils/overlayQuery'

const { projectName, projectLabel } = useProjectNames()
const route = useRoute()
// DEV-198: j / k move through the cards; Enter opens the focused one.
useListKeyNavigation('[data-board-card]')
const { projects, refresh: refreshProjects, loading: loadingProjects } = useProjects()
const {
  statuses,
  blockedStatuses,
  priorities,
  types,
  offeredCustomFields: availableCustomFields,
  refresh: refreshConfig,
  loading: loadingConfig,
  scope: configScope,
  tags: configuredTags,
  members,
  versionFields,
} = useConfig()
const { sprints, refresh: refreshSprints } = useSprints()
const { openTaskPanel } = useTaskPanelController()

const project = ref<string>(route.query.project ? String(route.query.project) : '')
// The URL's filters apply, as on the Tasks list (DEV-1448).
const filter = ref<Record<string, string>>(filtersFromQuery(route.query, ['project']))
const tasks = useBoardTasks(project, filter, { projects, loadingConfig })
const { items, loadingTasks, loadError, loadProgress, initialLoading, refreshBoardTasks } = tasks
const filterOptions = useFilterOptions(
  () => items.value,
  () => project.value,
  {
    scope: () => configScope.value,
    tags: () => configuredTags.value,
    members: () => members.value,
    versionFields: () => versionFields.value,
  },
)
const filterBarRef = ref<{ clear?: () => void } | null>(null)
const columnsDialogOpen = ref(false)
const fieldsMenuOpen = ref(false)
const filterPayload = computed(() => ({
  ...filter.value,
  ...(project.value || Object.prototype.hasOwnProperty.call(route.query, 'project') ? { project: project.value } : {}),
}))
const {
  hasFilters,
  onFilterUpdate,
  clearFilters: clearFiltersAction,
} = useProjectFilterSync(project, filter, {
  routePath: '/boards',
})

const sprintFilterOptions = useSprintFilterOptions(sprints)
const { releases: releaseList } = useReleases()
const releaseFilterOptions = useReleaseFilterOptions(releaseList)

// -- Card order (DEV-180, persisted per project) --------------------------
const boardSort = useBoardSort(project, filter)
const sortDirLabel = computed(() => {
  if (!boardSort.directional.value) return 'Sprint order follows the Sprints page'
  return boardSort.dir.value === 'asc'
    ? 'Ascending order (click for descending)'
    : 'Descending order (click for ascending)'
})

const columns = useBoardColumns({ project, projects, statuses, priorities, tasks, boardSort })
const { boardLayout, layoutStatuses, boardColumns, boardLanes, hiddenColumns, hiddenTaskCount, loadProjectStatuses } =
  columns
const swimlanes = useBoardSwimlanes({ project, priorities, types, versionFields, availableCustomFields, columns })
const { groupBy, groupByFieldNames, groupByFieldLabels } = swimlanes
const paging = useBoardPaging({ project, filter, columns, swimlanes })
const moves = useBoardMoves(tasks, columns)
const cards = useBoardCardFields({ project, sprints, availableCustomFields, completion: tasks.completion })
const { boardFields, boardFieldsOptions } = cards

// Phones show one lane at a time (DEV-419).
const compactLayout = useCompactLayout()
const filterBarSlot = computed(() => (compactLayout.value ? 'panel' : 'actions'))
const compactLanes = useBoardCompactLanes(project, filter, boardLanes)

const hasAnyFilters = computed(() => hasFilters.value || groupBy.value !== 'none')

function clearFilters() {
  clearFiltersAction(filterBarRef)
  swimlanes.clearGrouping()
}

function applyColumnsLayout(next: BoardLayout) {
  boardLayout.save(next)
  columnsDialogOpen.value = false
}

// The card's ⋯ sheet: move without dragging, or open the task.
const cardActionsTask = ref<TaskDTO | null>(null)
function openCardActions(task: TaskDTO) {
  cardActionsTask.value = task
}
function moveFromSheet(col: BoardColumnDescriptor) {
  const task = cardActionsTask.value
  cardActionsTask.value = null
  if (task) void moves.moveTask(task.id, col)
}
function openFromSheet() {
  const task = cardActionsTask.value
  cardActionsTask.value = null
  if (task) openTask(task.id)
}

function openTask(id: string) {
  openTaskPanel({ taskId: id })
}

/** Open the panel for a new task, in a status when one is given. */
function openCreate(status?: string) {
  openTaskPanel({
    taskId: 'new',
    initialProject: project.value || null,
    ...(status === undefined ? {} : { initialStatus: status }),
    onCreated: () => {
      refreshAll()
    },
  })
}

async function refreshAll() {
  // A reload retries project configs that failed earlier (DEV-1355).
  forgetFailedCompletionPolicies()
  await refreshProjects()
  await loadProjectStatuses()
  await refreshConfig(project.value)
  await refreshSprints(true)
  await refreshBoardTasks()
}

onMounted(async () => {
  // Shared with the app shell, which asks for both as the page opens (DEV-1359).
  await Promise.all([refreshProjects(), refreshSprints('recent')])
  await loadProjectStatuses()
  await refreshConfig(project.value)
  await refreshBoardTasks()
})

watch(
  () => route.query.project,
  async (value) => {
    project.value = value ? String(value) : ''
    await loadProjectStatuses()
    await refreshConfig(project.value)
    await refreshBoardTasks()
    boardLayout.load()
    swimlanes.reloadGrouping()
    boardSort.reload()
    paging.resetExpansion()
  },
)
</script>

<style scoped>
.filter-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

/* Sort field and direction read as one control. */
.board-chips-row__sort {
  display: inline-flex;
  align-items: center;
  gap: var(--space-1, 0.25rem);
}

.board-chips-row__sortdir {
  height: var(--control-height);
  min-height: var(--control-height);
}

.board-columns-button {
  gap: var(--space-2, 0.5rem);
}
.board-hidden-note {
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  margin-top: -8px;
  font-size: var(--text-sm, 0.875rem);
}
.board-hidden-note__action {
  white-space: nowrap;
}

/* DEV-1400: how much of a long first load has arrived. */
.board-load-progress {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 8px 0 0;
  font-size: var(--text-sm, 0.875rem);
}
.board-load-progress progress {
  width: 160px;
  accent-color: var(--color-accent, currentColor);
}

/* -- Refresh error banner ------------------------------------------------ */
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
</style>
