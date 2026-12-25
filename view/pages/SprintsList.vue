<template>
  <section class="col sprints-page" style="gap: 16px">
    <PageHeader
      clear-label="Clear sprint filters"
      :can-clear="filtersActive"
      reload-label="Refresh sprints"
      :reloading="busy"
      @clear="clearFilters"
      @reload="handleManualRefresh"
    >
      <template #title>Sprints</template>
      <template #view>
        <ColumnsMenu
          :open="columnMenuOpen"
          :options="columnOptions"
          :is-visible="isColumnVisible"
          :set-visible="toggleColumn"
          label="Table columns"
          @update:open="columnMenuOpen = $event"
          @reset="resetColumns"
        >
          <template #trigger="{ open, toggle }">
            <UiButton
              class="responsive-action"
              type="button"
              aria-label="Configure columns"
              title="Configure columns"
              :aria-expanded="open"
              @click="toggle"
            >
              <IconGlyph name="columns" aria-hidden="true" />
              <span class="responsive-action__label">Columns</span>
            </UiButton>
          </template>
        </ColumnsMenu>
      </template>
    </PageHeader>

    <div v-if="hasMissingSprints" class="alert warn">
      <p>
        Missing sprint files detected for <strong>{{ missingSprintMessage }}</strong>. Review assignments or run cleanup
        before creating new sprints.
      </p>
    </div>

    <SprintFormDialog :state="dialogs" :busy="busy" @refresh="handleManualRefresh" />
    <SprintDeleteDialog :state="dialogs" />

    <SprintAnalyticsDialog
      :open="analyticsModal.open"
      :sprints="sortedSprints"
      :selected-sprint-id="selectedAnalyticsSprintId"
      :summary="analyticsSummary"
      :summary-loading="summaryLoading"
      :summary-error="summaryError"
      :burndown="analyticsBurndown"
      :velocity="analyticsVelocity"
      :loading="analyticsLoading"
      :error="analyticsError"
      :velocity-loading="velocityLoading"
      :velocity-error="velocityError"
      :velocity-window-size="velocityWindowSize"
      :velocity-focus-sprint-ids="velocityFocusSprintIds"
      :active-tab="analyticsModal.tab"
      :burndown-metric="analyticsModal.burndownMetric"
      :velocity-metric="analyticsModal.velocityMetric"
      @close="closeAnalytics"
      @refresh="refreshAnalytics"
      @update:selected-sprint-id="selectAnalyticsSprint"
      @update:active-tab="setAnalyticsTab"
      @update:burndown-metric="setBurndownMetric"
      @update:velocity-metric="setVelocityMetric"
    />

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
        emit-project-key
        storage-key="lotar.sprints.filter"
        @update:value="onFilterUpdate"
      >
        <template #panel>
          <SprintViewSettings
            v-model:time-range="timeRange"
            :choices="timeRangeChoices"
            :show-allow-closed="showAllowClosedControl"
            v-model:allow-closed="allowClosed"
            v-model:highlight-multi-sprint="highlightMultiSprint"
          />
        </template>
        <template #actions>
          <UiButton
            class="create-sprint-button"
            type="button"
            aria-label="Create sprint"
            title="Create sprint"
            @click="openCreate"
          >
            <IconGlyph name="plus" aria-hidden="true" />
            <span>Sprint</span>
          </UiButton>
        </template>
      </FilterBar>
    </div>

    <p v-if="hiddenClosedCount" class="muted hint">
      Hiding {{ hiddenClosedCount }} completed sprint{{ hiddenClosedCount === 1 ? '' : 's' }} outside the selected
      window. Choose "All time" to include every sprint.
    </p>

    <LoadErrorCard
      v-if="sprintsError"
      what="the sprints"
      :message="sprintsError"
      :loading="sprintsLoading"
      data-testid="sprints-load-error"
      @retry="handleManualRefresh"
    />
    <LoadErrorCard
      v-if="tasksError"
      what="the tasks"
      :message="tasksError"
      :loading="tasksLoading"
      data-testid="sprint-tasks-load-error"
      @retry="refreshTasks"
    />

    <UiLoader v-if="!initialized" size="md" />

    <template v-else>
      <UiEmptyState
        v-if="
          !sprintsError && !tasksError && !backlogOrderError && !visibleSprints.length && !sortedBacklogTasks.length
        "
        title="No sprints yet"
        description="Create a sprint to start planning work."
        primary-label="Create sprint"
        @primary="openCreate"
      />

      <div class="col group-stack" style="gap: 12px">
        <SprintSection
          v-for="sprint in visibleSprints"
          :key="sprint.id"
          :sprint="sprint"
          :board="board"
          :delete-disabled="deleteDialogSubmitting"
          @insights="openAnalytics(sprint)"
          @edit="openEdit(sprint)"
          @delete="openDelete(sprint)"
        />
        <SprintBacklogSection ref="backlogRef" :board="board" />
      </div>
    </template>
    <Teleport to="body">
      <div
        v-if="reorderHint"
        id="task-order-tooltip"
        role="tooltip"
        class="task-order-tooltip"
        :style="{ left: `${reorderHint.x}px`, top: `${reorderHint.y}px`, width: `${reorderHint.width}px` }"
      >
        {{ automaticOrderHint }}
      </div>
    </Teleport>
  </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch, type ComponentPublicInstance } from 'vue'
import { useRoute } from 'vue-router'
import type { TaskOrderChangedEvent } from '../api/types'
import ColumnsMenu from '../components/ColumnsMenu.vue'
import FilterBar from '../components/FilterBar.vue'
import IconGlyph from '../components/IconGlyph.vue'
import LoadErrorCard from '../components/LoadErrorCard.vue'
import PageHeader from '../components/PageHeader.vue'
import SprintViewSettings from '../components/SprintViewSettings.vue'
import UiButton from '../components/UiButton.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiLoader from '../components/UiLoader.vue'
import SprintAnalyticsDialog from '../components/analytics/SprintAnalyticsDialog.vue'
import SprintBacklogSection from '../components/sprints/SprintBacklogSection.vue'
import SprintDeleteDialog from '../components/sprints/SprintDeleteDialog.vue'
import SprintFormDialog from '../components/sprints/SprintFormDialog.vue'
import SprintSection from '../components/sprints/SprintSection.vue'
import type { SprintBoard } from '../composables/sprints/sprintBoard'
import { useMultiSprintHints } from '../composables/sprints/useMultiSprintHints'
import { automaticOrderHint, useReorderHint } from '../composables/sprints/useReorderHint'
import { useSprintAnalyticsDialog } from '../composables/sprints/useSprintAnalyticsDialog'
import { useSprintColumns } from '../composables/sprints/useSprintColumns'
import { useSprintDialogs } from '../composables/sprints/useSprintDialogs'
import { useSprintDragDrop } from '../composables/sprints/useSprintDragDrop'
import { useSprintLifecycle } from '../composables/sprints/useSprintLifecycle'
import { useSprintSections } from '../composables/sprints/useSprintSections'
import { useSprintTaskLists } from '../composables/sprints/useSprintTaskLists'
import { useSprintTaskPanel } from '../composables/sprints/useSprintTaskPanel'
import { useSprintTasks } from '../composables/sprints/useSprintTasks'
import { useSprintWindow } from '../composables/sprints/useSprintWindow'
import { useConfig } from '../composables/useConfig'
import { useProjectFilterSync } from '../composables/useFilterBuilder'
import { useFilterOptions } from '../composables/useFilterOptions'
import { useRecordProjects } from '../composables/useRecordProjects'
import { useReleaseFilterOptions, useReleases } from '../composables/useReleases'
import { useSprintFilterOptions, useSprints } from '../composables/useSprints'
import { useSse } from '../composables/useSse'
import { featureSprintMeta } from '../features/registry'
import { folderOfProject, recordId, recordsInFolder, taskRecordKey } from '../utils/recordFolders'
import { onJson } from '../utils/sseJson'
import { eventTaskId } from '../utils/taskEventBatch'

const route = useRoute()

const {
  sprints,
  loading: sprintsLoading,
  error: sprintsError,
  refresh: refreshSprints,
  missingSprints,
  hasMissing: hasMissingSprints,
} = useSprints()
const { releases: releaseList } = useReleases()
const releaseFilterOptions = useReleaseFilterOptions(releaseList)
const {
  sprintDefaults,
  statuses,
  blockedStatuses,
  priorities,
  types,
  offeredCustomFields: availableCustomFields,
  versionFields,
  scope: configScope,
  tags: configuredTags,
  members,
  refresh: refreshConfigDefaults,
} = useConfig()

const filter = ref<Record<string, string>>(typeof route.query.q === 'string' ? { q: route.query.q } : {})
// Initialize from the route at setup so the FilterBar's first emit echoes the
// real project instead of a transient empty value that would strip ?project=
// from the URL before onMounted runs.
const project = ref<string>(route.query.project ? String(route.query.project) : '')
const filterBarRef = ref<{ clear?: () => void } | null>(null)
const filterPayload = computed(() => ({
  ...filter.value,
  ...(project.value || Object.prototype.hasOwnProperty.call(route.query, 'project') ? { project: project.value } : {}),
}))
const { onFilterUpdate, clearFilters: clearFiltersAction } = useProjectFilterSync(project, filter, {
  routePath: '/sprints',
})

// On a hub, the sprints the selected project's tickets can be in.
const scopedSprints = computed(() => recordsInFolder(sprints.value, folderOfProject(project.value)))
const sprintFilterOptions = useSprintFilterOptions(scopedSprints)

const sprintWindow = useSprintWindow(scopedSprints, sprintDefaults)
const {
  timeRange,
  timeRangeChoices,
  allowClosed,
  sortedSprints,
  visibleSprints,
  hiddenClosedCount,
  showAllowClosedControl,
} = sprintWindow

const taskState = useSprintTasks(filter, project, scopedSprints)
const {
  tasks,
  tasksLoading,
  tasksError,
  initialized,
  taskChanged,
  refreshTasks,
  scheduleTasksRefresh,
  supersedeTaskLoads,
} = taskState
const filterOptions = useFilterOptions(
  () => tasks.value,
  () => project.value,
  {
    scope: () => configScope.value,
    tags: () => configuredTags.value,
    members: () => members.value,
    versionFields: () => versionFields.value,
  },
)

const hint = useReorderHint()
const { reorderHint } = hint
const lists = useSprintTaskLists({ tasks, visibleSprints, versionFields, hideReorderHint: hint.hideReorderHint })
const { sortedBacklogTasks, backlogOrderLoading, backlogOrderError, refreshBacklogOrder, resetAllPagingOffsets } = lists
const sections = useSprintSections(visibleSprints)
const columns = useSprintColumns(lists.sortContainer)
const { columnMenuOpen, columnOptions, isColumnVisible, toggleColumn, resetColumns } = columns
const multiSprint = useMultiSprintHints(tasks, sprintWindow.sprintLookup)
const { highlightMultiSprint } = multiSprint

const lifecycle = useSprintLifecycle(refreshAll)
const { lifecycleBusy } = lifecycle
const drag = useSprintDragDrop({
  tasks,
  sprintWindow,
  lists,
  hint,
  draggingCol: columns.draggingCol,
  lifecycleBusy,
  supersedeTaskLoads,
  refreshAll,
})
const { reordering } = drag

const busy = computed(
  () =>
    reordering.value ||
    backlogOrderLoading.value ||
    sprintsLoading.value ||
    tasksLoading.value ||
    Object.keys(lifecycleBusy).length > 0,
)

const taskPanel = useSprintTaskPanel({
  tasks,
  project,
  allowClosed,
  busy,
  draggingTaskId: drag.draggingTaskId,
  isClosedSprintId: sprintWindow.isClosedSprintId,
  isLifecycleBusy: lifecycle.isLifecycleBusy,
  refreshAll,
})
const board: SprintBoard = {
  busy,
  columns,
  drag,
  hint,
  lifecycle,
  lists,
  multiSprint,
  sections,
  sprintWindow,
  taskPanel,
  taskState,
}

const dialogs = useSprintDialogs({ getTasksForSprint: lists.getTasksForSprint, project, refreshAll })
const { deleteDialogSubmitting, openCreate, openEdit, openDelete } = dialogs

const {
  analyticsModal,
  selectedAnalyticsSprintId,
  analyticsSummary,
  summaryLoading,
  summaryError,
  analyticsBurndown,
  analyticsVelocity,
  analyticsLoading,
  analyticsError,
  velocityLoading,
  velocityError,
  velocityWindowSize,
  velocityFocusSprintIds,
  openAnalytics,
  closeAnalytics,
  refreshAnalytics,
  selectAnalyticsSprint,
  setAnalyticsTab,
  setBurndownMetric,
  setVelocityMetric,
} = useSprintAnalyticsDialog(sortedSprints, sprintWindow.nonFutureSprints)

const backlogRef = ref<ComponentPublicInstance | null>(null)

const { projectsLabel } = useRecordProjects()
const missingSprintMessage = computed(() => {
  if (!hasMissingSprints.value) return ''
  return missingSprints.value
    .map((id) => {
      const projects = projectsLabel(id)
      return projects ? `#${recordId(id)} (${projects})` : `#${recordId(id)}`
    })
    .join(', ')
})

const filtersActive = computed(() => Object.entries(filter.value).some(([key, value]) => key !== 'order' && !!value))

watch(
  filter,
  () => {
    resetAllPagingOffsets()
    scheduleTasksRefresh()
  },
  { deep: true },
)

watch(
  () => project.value,
  (p, prev) => {
    refreshConfigDefaults(p || undefined).catch((error) => {
      console.warn('Failed to refresh sprint defaults', error)
    })
    if (prev !== undefined) {
      resetAllPagingOffsets()
      scheduleTasksRefresh()
    }
  },
  { immediate: true },
)

watch(
  () => route.hash,
  () => {
    focusBacklogIfRequested()
  },
)

watch(
  () => route.query.backlog,
  () => {
    focusBacklogIfRequested()
  },
)

function clearFilters() {
  clearFiltersAction(filterBarRef)
}

async function refreshAll(force: boolean | 'recent' = false) {
  try {
    await refreshSprints(force)
  } catch {
    // The page shows useSprints' error with a retry; the tasks load all the same.
  }
  await Promise.all([refreshTasks(), refreshBacklogOrder(), ...featureSprintMeta.value.map((meta) => meta.refresh())])
}

async function handleManualRefresh() {
  await refreshAll(true)
}

function focusBacklogIfRequested() {
  const wantsBacklog = route.hash === '#backlog' || route.query.backlog === '1'
  if (!wantsBacklog) return
  nextTick(() => {
    const el = backlogRef.value?.$el as HTMLElement | undefined
    el?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  })
}

let disposed = false
let orderSse: ReturnType<typeof useSse> | null = null
onMounted(() => {
  orderSse = useSse(
    '/api/events',
    { kinds: 'task_order_changed,task_created,task_updated,task_deleted' },
    {
      onReconnect: () => {
        void refreshAll(true)
      },
    },
  )
  onJson<TaskOrderChangedEvent>(orderSse, 'task_order_changed', ({ tasks: order, sprint_id: sprintId }) => {
    if (disposed) return
    if (!Array.isArray(order) || !order.every((id: unknown) => typeof id === 'string')) return
    if (sprintId != null && (!Number.isInteger(sprintId) || sprintId <= 0)) return
    lists.supersedeOrderLoads(sprintId == null ? null : taskRecordKey(order[0] ?? '', sprintId))
    // Notifications may race after commit; reconcile current metadata rather
    // than applying a delayed writer's snapshot over a newer order.
    void Promise.all([refreshTasks(), refreshBacklogOrder()])
  })
  // Tasks created, changed or deleted anywhere (the global New task button,
  // another tab, the CLI) show up here without a reload (DEV-248). Bursts
  // collapse into one refresh.
  for (const kind of ['task_created', 'task_updated', 'task_deleted']) {
    orderSse.on(kind, (event) => {
      if (!disposed) taskChanged(eventTaskId(event))
    })
  }

  void (async () => {
    // The app shell asks for the sprints as the page opens too (DEV-1359).
    await refreshAll('recent')
    focusBacklogIfRequested()
  })()
})

// Only the project: opening or closing a task (DEV-1468) changes the query too.
watch(
  () => route.query.project,
  async (projectQuery) => {
    const nextProject = projectQuery ? String(projectQuery) : ''
    if (nextProject !== project.value) {
      project.value = nextProject
      await refreshAll(true)
    }
  },
)

onUnmounted(() => {
  disposed = true
  orderSse?.close()
})
</script>

<style scoped>
.task-order-tooltip {
  position: fixed;
  z-index: var(--z-tooltip);
  width: 300px;
  max-width: calc(100vw - 16px);
  padding: 9px 12px;
  border: 1px solid color-mix(in oklab, var(--color-border) 80%, transparent);
  border-radius: var(--radius-popover);
  background: var(--color-bg);
  color: var(--color-fg);
  box-shadow: var(--shadow-popover);
  font-size: 0.8125rem;
  line-height: 1.4;
  pointer-events: none;
}

.alert.warn {
  padding: var(--space-3, 0.75rem) var(--space-4, 1rem);
  border-left: 4px solid var(--color-warning);
  background: color-mix(in oklab, var(--color-warning) 12%, transparent);
  border-radius: var(--radius-md, 0.375rem);
}

.filter-card {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 0;
  position: relative;
}

.hint {
  margin: -4px 0 0;
}

.group-stack {
  width: 100%;
}

.create-sprint-button:hover {
  background: var(--color-accent);
  color: var(--color-accent-contrast);
  border-color: transparent;
}

.create-sprint-button:hover .icon-glyph {
  color: inherit;
}
</style>
