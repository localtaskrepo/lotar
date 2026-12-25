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
        :blocked-statuses="blockedStatuses"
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
          <BulkActionsMenu v-if="bulk" :state="bulkActions" />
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
        @delete="openDeleteDialog([$event], 'single')"
        @restore="restoreTask"
        @delete-forever="openDeleteDialog([$event], 'single', true)"
        @update-title="onUpdateTitle"
        @update-tags="onUpdateTags"
        @edit-tags="onEditTags"
        @set-status="onQuickStatus"
        @assign="openAssignDialog([$event], 'single')"
        @unassign="unassignTasks([$event])"
        @sprint-add="openSprintDialog([$event], 'add')"
        @sprint-remove="openSprintDialog([$event], 'remove')"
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

    <TaskAssignDialog :state="assignment" />
    <TaskFieldDialog :state="fieldDialog" />
    <SprintAssignDialog
      v-model:selection="sprintDialogSelection"
      v-model:allow-closed="sprintDialogAllowClosed"
      v-model:keep-existing="sprintDialogKeepExisting"
      :open="sprintDialogOpen"
      :title="sprintDialogTitle"
      :hint="`Choose the sprint target for the selected task${sprintDialogIds.length === 1 ? '' : 's'}.`"
      :mode="sprintDialogMode"
      :options="sprintOptions"
      :submitting="sprintDialogSubmitting"
      offer-keep-existing
      @close="closeSprintDialog()"
      @submit="submitSprintDialog"
    />
    <TaskReleaseDialog :state="releaseActions" />
    <TaskDeleteDialog :state="deletion" />
  </section>
</template>

<script setup lang="ts">
import { OVERLAY_QUERY_KEYS, filtersFromQuery, overlayQuery } from '../utils/overlayQuery'
import { errorMessage } from '../utils/errors'
import PageHeader from '../components/PageHeader.vue'
import { computed, onMounted, onUnmounted, ref, shallowRef, watch } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { api } from '../api/client'
import type { TaskDTO, TaskEvent } from '../api/types'
import ColumnsMenu from '../components/ColumnsMenu.vue'
import FilterBar from '../components/FilterBar.vue'
import IconGlyph from '../components/IconGlyph.vue'
import SprintAssignDialog from '../components/SprintAssignDialog.vue'
import TaskTable from '../components/TaskTable.vue'
import BulkActionsMenu from '../components/tasks/BulkActionsMenu.vue'
import TaskAssignDialog from '../components/tasks/TaskAssignDialog.vue'
import TaskDeleteDialog from '../components/tasks/TaskDeleteDialog.vue'
import TaskFieldDialog from '../components/tasks/TaskFieldDialog.vue'
import TaskReleaseDialog from '../components/tasks/TaskReleaseDialog.vue'
import { showToast } from '../components/toast'
import { onJson } from '../utils/sseJson'
import UiButton from '../components/UiButton.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiLoader from '../components/UiLoader.vue'
import UiPagination from '../components/UiPagination.vue'
import { useBulkTaskActions } from '../composables/tasks/useBulkTaskActions'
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
import { isDeletedTask } from '../utils/text'
import { storageGetJson, storageRemove, storageSetJson } from '../utils/storage'
import { toDateKey } from '../utils/date'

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
  blockedStatuses,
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

const bulkActions = useBulkTaskActions({
  store,
  filter,
  queryTasks,
  shownTasks,
  selectionReady,
  members,
  configScope,
  declaredCustomFields,
  availableCustomFields,
  versionFields,
  sprints,
  activeSprints,
  sprintsLoading,
  releaseList,
  releaseLookup,
  captureScope: () => {
    const request = filterGeneration
    return () => request === filterGeneration
  },
  refreshSprints: () => refreshSprints(true),
  refreshReleases: () => refreshReleases(true),
  refreshTasks: () => applyFilter(filter.value, 'none'),
})
const {
  bulk,
  selectedIds,
  scopedSelection,
  toggleBulkMode,
  setSelectedIds,
  resetSelection,
  assignment,
  fieldDialog,
  sprintDialog,
  releaseActions,
  deletion,
} = bulkActions
const { openAssignDialog, unassignTasks } = assignment
const {
  sprintOptions,
  sprintDialogOpen,
  sprintDialogSubmitting,
  sprintDialogIds,
  sprintDialogMode,
  sprintDialogSelection,
  sprintDialogAllowClosed,
  sprintDialogKeepExisting,
  sprintDialogTitle,
  openSprintDialog,
  closeSprintDialog,
  submitSprintDialog,
} = sprintDialog
const { openReleaseDialog } = releaseActions
const { openDeleteDialog, restoreTask } = deletion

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

function formatActivityMessage(kind: 'task_created' | 'task_updated' | 'task_deleted', payload: TaskEvent) {
  const id = payload.id
  const actor = payload.triggered_by
  const title = payload.title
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

function handleTaskEvent(kind: 'task_created' | 'task_updated' | 'task_deleted', payload: TaskEvent) {
  const id = payload.id
  const actor = payload.triggered_by
  const title = payload.title
  if (id) {
    if (kind === 'task_deleted') {
      removeTaskTouch(id)
    } else {
      const touchKind = kind === 'task_created' ? 'created' : 'updated'
      markTaskTouch({ id, kind: touchKind, actor, title, time: payload.modified })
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
    sseUnsubscribers.push(onJson<TaskEvent>(stream, kind, (payload) => handleTaskEvent(kind, payload)))
  })
}
onMounted(async () => {
  pageLimit.value = clampPageLimit(readTasksPageSizePreference())
  pageOffset.value = clampOffset(queryInt(route.query.offset, 0))
  const initialFilter = filtersFromQuery(route.query, ['offset'])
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
    const nextFilter = filtersFromQuery(query, ['offset'])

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
    resetSelection()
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
</style>
