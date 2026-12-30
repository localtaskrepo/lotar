<template>
  <section class="col releases-page" style="gap: 16px">
    <PageHeader reload-label="Refresh releases" :reloading="busy" @reload="refreshAll">
      <template #title>
        Releases
        <span v-if="project" class="muted app-page-header__project" :title="projectLabel(project)"
          >— {{ projectName(project) }}</span
        >
      </template>
      <template #toolbar>
        <UiSelect
          v-if="projects.length > 1 || project"
          :model-value="project"
          aria-label="Project"
          data-testid="release-project"
          @update:model-value="setProject"
        >
          <option value="">All projects</option>
          <option v-for="item in projects" :key="item.prefix" :value="item.prefix">
            {{ formatProjectLabel(item) }}
          </option>
        </UiSelect>
        <UiButton class="releases-create" type="button" data-testid="release-create" @click="openCreate">
          <IconGlyph name="plus" aria-hidden="true" />
          <span>Release</span>
        </UiButton>
      </template>
    </PageHeader>

    <div v-if="releases.length" class="releases-filters" role="search" aria-label="Find releases and tickets">
      <UiInput
        :model-value="search"
        type="search"
        class="releases-filters__search"
        placeholder="Search version, label, notes, ticket ID or title"
        aria-label="Search releases and tickets"
        data-testid="release-search"
        @update:model-value="setSearch"
      />
      <UiSelect
        :model-value="stateFilter"
        aria-label="Release status"
        data-testid="release-state-filter"
        @update:model-value="setStateFilter"
      >
        <option value="">All releases</option>
        <option value="planned">Planned</option>
        <option value="released">Released</option>
        <option value="overdue">Overdue</option>
      </UiSelect>
    </div>

    <div v-if="selectedCount" class="card releases-bulk" role="region" aria-label="Selected tickets">
      <span class="releases-bulk__count">{{ selectedCount }} selected</span>
      <select
        v-model="bulkTarget"
        class="input releases-bulk__target"
        aria-label="Target release"
        data-testid="release-bulk-target"
      >
        <option v-if="!bulkReleases.length" value="" disabled>Select tickets of one project</option>
        <option v-for="release in bulkReleases" :key="release.id" :value="String(release.id)">
          {{ release.display_name }}
        </option>
      </select>
      <div class="releases-bulk__actions">
        <UiButton type="button" :disabled="assigning || !bulkTarget" data-testid="release-bulk-add" @click="bulkAdd">
          Add to
        </UiButton>
        <UiButton type="button" :disabled="assigning || !bulkTarget" data-testid="release-bulk-move" @click="bulkMove">
          Move to
        </UiButton>
        <UiButton
          type="button"
          :disabled="assigning || !selectedInReleases"
          :title="
            selectedInReleases ? 'Remove from the release each ticket was selected in' : 'Select tickets in a release'
          "
          data-testid="release-bulk-remove"
          @click="bulkRemove"
        >
          Remove from release
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="assigning" @click="clearSelection">Clear</UiButton>
      </div>
    </div>

    <UiLoader v-if="!initialized" size="md" />

    <div v-else-if="loadError && !releases.length" class="card releases-error" role="alert">
      <span>Could not load releases: {{ loadError }}</span>
      <UiButton variant="ghost" type="button" :disabled="busy" @click="refreshAll">Retry</UiButton>
    </div>

    <template v-else>
      <div v-if="loadError" class="card releases-error" role="alert">
        <span>Refresh failed: {{ loadError }}</span>
        <UiButton variant="ghost" type="button" :disabled="busy" @click="refreshAll">Retry</UiButton>
      </div>

      <UiEmptyState
        v-if="!releases.length"
        title="No releases yet"
        description="Create a release to plan which tickets ship in which version."
        primary-label="Create release"
        @primary="openCreate"
      />

      <div v-if="releases.length && !visibleReleases.length" class="card releases-no-match" role="status">
        <span>No releases match.</span>
        <UiButton variant="ghost" type="button" data-testid="release-clear-filters" @click="clearFilters">
          Clear filters
        </UiButton>
      </div>

      <div class="col releases-stack">
        <UiCard
          v-for="release in visibleReleases"
          :key="release.id"
          class="release-group"
          :class="{ 'release-group--drop': dropTarget === release.id }"
          :data-release-id="release.id"
          data-testid="release-group"
          @dragenter.prevent="onDragEnter(release.id)"
          @dragover.prevent="onDragOver($event, release.id)"
          @dragleave="onDragLeave($event, release.id)"
          @drop.prevent="onDrop(release.id)"
        >
          <header class="group-header">
            <button
              class="collapse-btn"
              type="button"
              :aria-expanded="isExpanded(release.id)"
              :aria-label="`${isExpanded(release.id) ? 'Collapse' : 'Expand'} ${release.display_name}`"
              @click="toggleExpanded(release.id)"
            >
              <span aria-hidden="true">{{ isExpanded(release.id) ? '▾' : '▸' }}</span>
            </button>
            <div class="group-title">
              <div class="group-title__heading">
                <h2>{{ release.display_name }}</h2>
                <span
                  class="badge"
                  :class="release.state === 'released' ? 'badge--success' : 'badge--info'"
                  data-testid="release-state"
                  >{{ release.state }}</span
                >
                <span v-if="release.overdue" class="badge badge--danger" data-testid="release-overdue">overdue</span>
              </div>
              <div class="group-meta">
                <div class="meta-item">
                  <span class="meta-label">ID</span>
                  <span class="meta-value">#{{ recordId(release.id) }}</span>
                </div>
                <div v-if="projectsLabel(release.id)" class="meta-item" data-testid="release-projects">
                  <span class="meta-label">Project</span>
                  <span class="meta-value">{{ projectsLabel(release.id) }}</span>
                </div>
                <div v-if="release.planned_date" class="meta-item" :class="{ 'meta-item--danger': release.overdue }">
                  <span class="meta-label">Planned</span>
                  <span class="meta-value">{{ formatDay(release.planned_date) }}</span>
                </div>
                <div v-if="release.released_at" class="meta-item">
                  <span class="meta-label">Released</span>
                  <span class="meta-value" :title="release.released_at">{{ formatDay(release.released_at) }}</span>
                </div>
                <div v-if="release.notes" class="meta-item meta-item--notes" :title="release.notes">
                  <span class="meta-label">Notes</span>
                  <span class="meta-value meta-value--truncate">{{ release.notes }}</span>
                </div>
              </div>
            </div>
            <div class="release-progress-block">
              <span class="group-count" data-testid="release-counts">
                <UiHoverButton
                  v-if="statusRowsOf(release)"
                  :label="`${release.display_name}: ${countsText(release)}, count per status`"
                >
                  {{ countsText(release) }}
                  <template #card><UiBreakdown :rows="statusRowsOf(release) ?? []" /></template>
                </UiHoverButton>
                <template v-else>{{ countsText(release) }}</template>
              </span>
              <div
                v-if="countsKnown(release.id)"
                class="release-progress"
                role="progressbar"
                :aria-label="`${release.display_name} progress`"
                aria-valuemin="0"
                :aria-valuemax="countsOf(release).total"
                :aria-valuenow="countsOf(release).done"
              >
                <span class="release-progress__bar" :style="{ width: `${progressPercent(release)}%` }"></span>
              </div>
            </div>
            <div class="group-actions">
              <UiLoader v-if="lifecycleBusy === release.id" size="sm" />
              <UiButton
                v-if="release.state !== 'released'"
                class="small"
                type="button"
                data-testid="release-mark-released"
                :aria-label="`Mark released: ${release.display_name}`"
                :disabled="lifecycleBusy !== null"
                @click="markReleased(release)"
              >
                Mark released
              </UiButton>
              <UiButton
                v-else
                class="small"
                type="button"
                data-testid="release-reopen"
                :aria-label="`Reopen ${release.display_name}`"
                :disabled="lifecycleBusy !== null"
                @click="reopen(release)"
              >
                Reopen
              </UiButton>
              <UiButton
                icon-only
                type="button"
                :aria-label="`Edit ${release.display_name}`"
                title="Edit release"
                @click="openEdit(release)"
              >
                <IconGlyph name="edit" />
              </UiButton>
              <UiButton
                class="release-delete-button"
                icon-only
                type="button"
                :aria-label="`Delete ${release.display_name}`"
                title="Delete release"
                data-testid="release-delete"
                @click="openDelete(release)"
              >
                <IconGlyph name="trash" />
              </UiButton>
            </div>
          </header>
          <div
            v-if="releaseErrors[release.id]"
            class="release-tasks-error"
            role="alert"
            data-testid="release-tasks-error"
          >
            <span>
              Could not load the tickets of {{ release.display_name }}: {{ releaseErrors[release.id] }}
              <span v-if="visibleTasks(release.id).length" class="release-tasks-error__stale"
                >The tickets listed may be out of date.</span
              >
            </span>
            <UiButton
              variant="ghost"
              type="button"
              :aria-label="`Retry loading ${release.display_name}`"
              :disabled="busy"
              @click="retryRelease(release.id)"
            >
              Retry
            </UiButton>
          </div>
          <div v-show="isExpanded(release.id)" class="group-body">
            <p v-if="tasksLoading && !releaseTasks[release.id]" class="muted empty-placeholder">Loading tickets…</p>
            <p v-else-if="!visibleTasks(release.id).length" class="muted empty-placeholder">
              <template v-if="ticketsKnown(release.id)">
                {{ project ? `No ${projectName(project)} tickets in this release.` : 'No tickets in this release.' }}
              </template>
              Drag tickets here from the backlog or another release.
            </p>
            <ReleaseTaskTable
              v-else
              :tasks="visibleTasks(release.id)"
              :source="release.id"
              :caption="`Tickets in ${release.display_name}`"
              :is-selected="isSelected"
              :dragging-id="dragging?.task ?? null"
              @toggle="toggleSelected"
              @toggle-all="toggleAll"
              @open="openTask"
              @dragstart="onTaskDragStart"
              @dragend="onTaskDragEnd"
            />
          </div>
        </UiCard>

        <UiCard
          id="backlog"
          class="release-group backlog-group"
          :class="{ 'release-group--drop': dropTarget === 'backlog' }"
          data-release-id="backlog"
          data-testid="release-backlog"
          @dragenter.prevent="onDragEnter('backlog')"
          @dragover.prevent="onDragOver($event, 'backlog')"
          @dragleave="onDragLeave($event, 'backlog')"
          @drop.prevent="onDrop('backlog')"
        >
          <header class="group-header">
            <button
              class="collapse-btn"
              type="button"
              :aria-expanded="isExpanded('backlog')"
              :aria-label="isExpanded('backlog') ? 'Collapse backlog' : 'Expand backlog'"
              @click="toggleExpanded('backlog')"
            >
              <span aria-hidden="true">{{ isExpanded('backlog') ? '▾' : '▸' }}</span>
            </button>
            <div class="group-title">
              <h2>Not in a release</h2>
              <div class="group-meta">
                <span class="muted">Open tickets in no release. Drop a ticket here to take it out of a release.</span>
              </div>
            </div>
            <span class="group-count" data-testid="release-backlog-count">{{ backlogCountText }}</span>
          </header>
          <div v-show="isExpanded('backlog')" class="group-body">
            <p v-if="!backlogLoaded" class="muted empty-placeholder">
              {{ tasksLoading ? 'Loading tickets…' : 'Tickets not loaded.' }}
            </p>
            <p v-else-if="!backlog.length" class="muted empty-placeholder">Every open ticket is in a release.</p>
            <ReleaseTaskTable
              v-else
              :tasks="backlog"
              :source="null"
              caption="Open tickets in no release"
              :is-selected="isSelected"
              :dragging-id="dragging?.task ?? null"
              @toggle="toggleSelected"
              @toggle-all="toggleAll"
              @open="openTask"
              @dragstart="onTaskDragStart"
              @dragend="onTaskDragEnd"
            />
            <UiPagination
              :offset="backlogOffset"
              :total="backlogTotal"
              :page-size="pageSize"
              :disabled="busy"
              ariaLabel="Backlog pagination"
              @page="goToBacklogPage"
            />
          </div>
        </UiCard>
      </div>
    </template>

    <UiModal
      :open="dialog.open"
      :aria-label="dialog.mode === 'create' ? 'Create release' : 'Edit release'"
      initial-focus="[data-autofocus]"
      @close="closeDialog"
    >
      <form class="col release-form" data-testid="release-form" @submit.prevent="submitDialog">
        <header class="row release-form__header">
          <h2>{{ dialog.mode === 'create' ? 'Create release' : 'Edit release' }}</h2>
          <UiButton
            icon-only
            variant="ghost"
            type="button"
            aria-label="Close dialog"
            :disabled="dialog.submitting"
            @click="closeDialog"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <label v-if="dialog.mode === 'create' && projectOptions.length" class="release-form__field">
          <span class="muted">Project</span>
          <select v-model="form.project" class="input" data-testid="release-form-project">
            <option v-for="option in projectOptions" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </select>
        </label>
        <div class="release-form__grid">
          <label class="release-form__field">
            <span class="muted">Version *</span>
            <input
              v-model="form.version"
              class="input"
              placeholder="0.15.0"
              required
              data-autofocus
              data-testid="release-form-version"
            />
          </label>
          <label class="release-form__field">
            <span class="muted">Label</span>
            <input v-model="form.label" class="input" placeholder="Optional name" />
          </label>
          <label class="release-form__field">
            <span class="muted">Planned date</span>
            <input v-model="form.planned_date" class="input" type="date" data-testid="release-form-planned" />
          </label>
          <label class="release-form__field">
            <span class="muted">Released on</span>
            <input v-model="form.released_at" class="input" type="date" />
          </label>
        </div>
        <label class="release-form__field">
          <span class="muted">Notes</span>
          <textarea v-model="form.notes" class="input" rows="3" placeholder="Release notes"></textarea>
        </label>
        <p v-if="dialog.error" class="release-form__error" role="alert">{{ dialog.error }}</p>
        <footer class="row release-form__footer">
          <UiButton variant="primary" type="submit" :disabled="dialog.submitting" data-testid="release-form-submit">
            {{
              dialog.submitting
                ? dialog.mode === 'create'
                  ? 'Creating…'
                  : 'Saving…'
                : dialog.mode === 'create'
                  ? 'Create release'
                  : 'Save changes'
            }}
          </UiButton>
          <UiButton variant="ghost" type="button" :disabled="dialog.submitting" @click="closeDialog">Cancel</UiButton>
        </footer>
      </form>
    </UiModal>

    <UiModal :open="deleteDialog.open" :aria-label="`Delete ${deleteDialog.name}`" @close="closeDelete">
      <div class="col release-form">
        <header class="row release-form__header">
          <h2>Delete {{ deleteDialog.name }}</h2>
        </header>
        <p>
          The release record is removed.
          <template v-if="deleteDialog.count">
            {{ deleteDialog.count }} ticket{{ deleteDialog.count === 1 ? '' : 's' }} will leave it; their other releases
            stay.
          </template>
        </p>
        <footer class="row release-form__footer">
          <UiButton
            variant="danger"
            type="button"
            :disabled="deleteDialog.submitting"
            data-testid="release-delete-confirm"
            @click="confirmDelete"
          >
            {{ deleteDialog.submitting ? 'Deleting…' : 'Delete release' }}
          </UiButton>
          <UiButton variant="ghost" type="button" :disabled="deleteDialog.submitting" @click="closeDelete"
            >Cancel</UiButton
          >
        </footer>
      </div>
    </UiModal>
  </section>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api } from '../api/client'
import type { ReleaseBacklogResponse, ReleaseListItem, ReleaseUpdateRequest, TaskDTO } from '../api/types'
import IconGlyph from '../components/IconGlyph.vue'
import PageHeader from '../components/PageHeader.vue'
import ReleaseTaskTable from '../components/ReleaseTaskTable.vue'
import { showToast } from '../components/toast'
import UiBreakdown from '../components/UiBreakdown.vue'
import UiButton from '../components/UiButton.vue'
import UiCard from '../components/UiCard.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiHoverButton from '../components/UiHoverButton.vue'
import UiInput from '../components/UiInput.vue'
import UiLoader from '../components/UiLoader.vue'
import UiModal from '../components/UiModal.vue'
import UiPagination from '../components/UiPagination.vue'
import UiSelect from '../components/UiSelect.vue'
import { useProjectNames } from '../composables/useProjectNames'
import { useProjects } from '../composables/useProjects'
import { useRecordProjects } from '../composables/useRecordProjects'
import { useReleases } from '../composables/useReleases'
import { useSse } from '../composables/useSse'
import { useTaskPanelController } from '../composables/useTaskPanelController'
import { taskStatusRows } from '../utils/breakdown'
import { formatTaskDate, toDateInputValue } from '../utils/date'
import { errorMessage } from '../utils/errors'
import { readTasksPageSizePreference } from '../utils/preferences'
import { formatProjectLabel } from '../utils/projectLabels'
import {
  canHoldTask,
  folderOfProject,
  folderOfTasks,
  recordId,
  recordsInFolder,
  taskRecordKey,
} from '../utils/recordFolders'
import { createGapRetry, createTaskEventBatch, eventTaskId } from '../utils/taskEventBatch'
import { projectOf } from '../utils/text'
import { compareVersionText } from '../utils/versions'

type Section = number | 'backlog'

const { releases: allReleases, refresh: refreshReleases } = useReleases()
const { projectsLabel, projectOptions, defaultProject } = useRecordProjects()
const { openTaskPanel } = useTaskPanelController()
const { projects, refresh: refreshProjects } = useProjects()
const { projectName, projectLabel } = useProjectNames()
const route = useRoute()
const router = useRouter()

const initialized = ref(false)
const busy = ref(false)
const tasksLoading = ref(false)
const loadError = ref('')
/** The tickets of each release that has loaded; after a failed reload, the ones loaded before. */
const releaseTasks = ref<Record<number, TaskDTO[]>>({})
/** Why the last load of a release's tickets failed; empty when it succeeded. */
const releaseErrors = ref<Record<number, string>>({})
const backlog = ref<TaskDTO[]>([])
/** Whether `backlog` and `backlogTotal` are of the project shown. */
const backlogLoaded = ref(false)
const backlogTotal = ref(0)
const backlogOffset = ref(0)
const backlogCountText = computed(() => {
  if (!backlogLoaded.value) return tasksLoading.value ? 'Loading…' : 'Count unknown'
  return `${backlogTotal.value} ticket${backlogTotal.value === 1 ? '' : 's'}`
})
const pageSize = ref(readTasksPageSizePreference())

// Released releases start collapsed, unless a search found tickets in them;
// a toggle overrides that per section.
const toggled = reactive(new Map<Section, boolean>())
function isExpanded(section: Section): boolean {
  const explicit = toggled.get(section)
  if (explicit !== undefined) return explicit
  if (section === 'backlog') return true
  if (searchText.value && !releaseMatches(section) && visibleTasks(section).length) return true
  return releases.value.find((release) => release.id === section)?.state !== 'released'
}
function toggleExpanded(section: Section) {
  toggled.set(section, !isExpanded(section))
}

function formatDay(value: string): string {
  return formatTaskDate(value, { year: 'numeric', month: 'short', day: 'numeric' })
}

// The project filter (`?project=`) narrows the tickets shown. A folder's releases span its projects; on a hub, the
// releases of the other folders go.
const project = ref(typeof route.query.project === 'string' ? route.query.project : '')
const releases = computed(() => recordsInFolder(allReleases.value, folderOfProject(project.value)))

function setProject(next: string) {
  if (next === project.value) return
  const query = { ...route.query }
  if (next) query.project = next
  else delete query.project
  void router.replace({ query })
}

watch(
  () => route.query.project,
  (value) => {
    const next = typeof value === 'string' ? value : ''
    if (next === project.value) return
    project.value = next
    clearBacklog()
    clearSelection()
    void refreshAll()
  },
)

/** Forgets the backlog of the previous project, so a failed load can't leave it on the page. */
function clearBacklog() {
  backlog.value = []
  backlogTotal.value = 0
  backlogOffset.value = 0
  backlogLoaded.value = false
}

function shownTasks(id: number): TaskDTO[] {
  const tasks = releaseTasks.value[id] ?? []
  return project.value ? tasks.filter((task) => projectOf(task.id) === project.value) : tasks
}

// Search (`?q=`) and status (`?state=`) narrow the releases shown, newest first (DEV-1320).
type StateFilter = '' | 'planned' | 'released' | 'overdue'
const STATE_FILTERS: StateFilter[] = ['planned', 'released', 'overdue']

const queryText = (value: unknown) => (typeof value === 'string' ? value : '')
const queryState = (value: unknown): StateFilter => STATE_FILTERS.find((state) => state === value) ?? ''

const search = ref(queryText(route.query.q))
const stateFilter = ref<StateFilter>(queryState(route.query.state))
const searchText = computed(() => search.value.trim().toLowerCase())

/** Sets `q` and `state` in the URL; an empty value drops the key. */
function replaceQuery(patch: Partial<Record<'q' | 'state', string>>) {
  const query = Object.fromEntries(Object.entries(route.query).filter(([key]) => !(key in patch)))
  for (const [key, value] of Object.entries(patch)) if (value) query[key] = value
  void router.replace({ query })
}

function setSearch(next: string) {
  search.value = next
  replaceQuery({ q: next.trim() })
}

function setStateFilter(next: string) {
  stateFilter.value = queryState(next)
  replaceQuery({ state: stateFilter.value })
}

function clearFilters() {
  search.value = ''
  stateFilter.value = ''
  replaceQuery({ q: '', state: '' })
}

watch(
  () => route.query.q,
  (value) => {
    if (queryText(value) !== search.value.trim()) search.value = queryText(value)
  },
)
watch(
  () => route.query.state,
  (value) => {
    stateFilter.value = queryState(value)
  },
)

/** Planned releases first, then released ones, each by version descending. */
const orderedReleases = computed(() =>
  [...releases.value].sort(
    (a, b) =>
      Number(a.state === 'released') - Number(b.state === 'released') ||
      compareVersionText(b.version, a.version) ||
      b.id - a.id,
  ),
)

function releaseMatches(id: number): boolean {
  const release = releases.value.find((entry) => entry.id === id)
  if (!release) return false
  return [release.version, release.label, release.display_name, release.notes].some((field) =>
    field?.toLowerCase().includes(searchText.value),
  )
}

function taskMatches(task: TaskDTO): boolean {
  return task.id.toLowerCase().includes(searchText.value) || task.title.toLowerCase().includes(searchText.value)
}

/** Whether the tickets held for a release are its current ones: they loaded, and no reload failed since. */
function ticketsKnown(id: number): boolean {
  return Boolean(releaseTasks.value[id]) && !releaseErrors.value[id]
}

/** A release that matches the search shows all its tickets, else only the matching ones. */
function visibleTasks(id: number): TaskDTO[] {
  const tasks = shownTasks(id)
  if (!searchText.value || releaseMatches(id)) return tasks
  return tasks.filter(taskMatches)
}

function stateMatches(release: ReleaseListItem): boolean {
  if (stateFilter.value === 'overdue') return release.overdue
  if (stateFilter.value) return release.state === stateFilter.value
  return true
}

/** A search can't tell whether a release that failed to load holds a match, so that release stays. */
function searchFinds(id: number): boolean {
  return !searchText.value || releaseMatches(id) || visibleTasks(id).length > 0 || Boolean(releaseErrors.value[id])
}

const visibleReleases = computed(() =>
  orderedReleases.value.filter((release) => stateMatches(release) && searchFinds(release.id)),
)

/** Counts over the shown tickets when a project is picked, else the release's own. */
function countsOf(release: ReleaseListItem): { open: number; done: number; total: number } {
  if (!project.value) return { open: release.open_count, done: release.done_count, total: release.task_count }
  const tasks = shownTasks(release.id)
  const done = tasks.filter((task) => task.task_state?.is_done).length
  return { open: tasks.length - done, done, total: tasks.length }
}

/** The release list carries the counts over all projects; those of one project need the release's tickets. */
const countsKnown = (id: number) => !project.value || ticketsKnown(id)

function countsText(release: ReleaseListItem): string {
  if (!countsKnown(release.id))
    return releaseErrors.value[release.id] || !tasksLoading.value ? 'Count unknown' : 'Loading…'
  const { open, done } = countsOf(release)
  return `${open} open · ${done} done`
}

const statusRowsOf = (release: ReleaseListItem) =>
  ticketsKnown(release.id) ? taskStatusRows(shownTasks(release.id)) : null

function progressPercent(release: ReleaseListItem): number {
  const { done, total } = countsOf(release)
  return total ? Math.round((done / total) * 100) : 0
}

let loadGeneration = 0

type ReleaseLoad = { id: number; tasks: TaskDTO[] } | { id: number; error: string }

async function loadReleaseTasks(id: number): Promise<ReleaseLoad> {
  try {
    const response = await api.releaseGet(id)
    return { id, tasks: Array.isArray(response.tasks) ? response.tasks : [] }
  } catch (error: unknown) {
    return { id, error: errorMessage(error) || 'Request failed' }
  }
}

/** Shows what loaded; a release that failed keeps the tickets it had, next to its error. A deleted one goes. */
function applyReleaseLoads(loads: ReleaseLoad[]) {
  const listed = new Set(releases.value.map((release) => String(release.id)))
  const stillListed = <T,>(byRelease: Record<number, T>): Record<number, T> =>
    Object.fromEntries(Object.entries(byRelease).filter(([id]) => listed.has(id)))
  const tasks = stillListed(releaseTasks.value)
  const errors = stillListed(releaseErrors.value)
  for (const load of loads) {
    errors[load.id] = 'error' in load ? load.error : ''
    if ('tasks' in load) tasks[load.id] = load.tasks
  }
  releaseTasks.value = tasks
  releaseErrors.value = errors
}

/** Loads the tickets of one release again. `busy` holds back live patches of the rows meanwhile. */
async function retryRelease(id: number) {
  if (busy.value) return
  const generation = ++loadGeneration
  busy.value = true
  const load = await loadReleaseTasks(id)
  if (generation !== loadGeneration) return
  applyReleaseLoads([load])
  pruneSelection()
  busy.value = false
}

async function loadBacklog() {
  return api.releaseBacklog({
    limit: pageSize.value,
    offset: backlogOffset.value,
    ...(project.value ? { project: project.value } : {}),
  })
}

async function refreshAll() {
  const generation = ++loadGeneration
  busy.value = true
  tasksLoading.value = true
  try {
    await refreshReleases(true)
    const backlogLoad = loadBacklog()
    const [loads] = await Promise.all([
      Promise.all(releases.value.map((release) => loadReleaseTasks(release.id))),
      // Its failure is reported below, once the releases that loaded show.
      backlogLoad.catch(() => null),
    ])
    if (generation !== loadGeneration) return
    applyReleaseLoads(loads)
    const backlogPage = await backlogLoad
    backlog.value = Array.isArray(backlogPage.tasks) ? backlogPage.tasks : []
    backlogTotal.value = backlogPage.total
    backlogLoaded.value = true
    if (backlogOffset.value > 0 && backlogOffset.value >= backlogPage.total) {
      backlogOffset.value = Math.max(0, Math.floor((backlogPage.total - 1) / pageSize.value) * pageSize.value)
    }
    loadError.value = ''
  } catch (error: unknown) {
    if (generation === loadGeneration) loadError.value = errorMessage(error) || 'Failed to load releases'
  } finally {
    if (generation === loadGeneration) {
      // Also after a failure: what did load may have taken a selected ticket off the page.
      pruneSelection()
      busy.value = false
      tasksLoading.value = false
      initialized.value = true
    }
  }
}

async function goToBacklogPage(page: number) {
  backlogOffset.value = Math.max(0, (page - 1) * pageSize.value)
  await refreshAll()
}

function openTask(task: TaskDTO) {
  const prefix = projectOf(task.id)
  openTaskPanel({ taskId: task.id, initialProject: prefix || null, onUpdated: () => void refreshAll() })
}

// --- Selection: a ticket is selected in the section it was picked from ---

const selection = ref(new Map<string, { task: string; source: number | null }>())
const bulkTarget = ref('')
const assigning = ref(false)

const selectionKey = (task: string, source: number | null) => `${source ?? 'backlog'}:${task}`
const selectedCount = computed(() => new Set([...selection.value.values()].map((entry) => entry.task)).size)
const selectedInReleases = computed(() => [...selection.value.values()].some((entry) => entry.source !== null))

function isSelected(task: string, source: number | null): boolean {
  return selection.value.has(selectionKey(task, source))
}

function toggleSelected(task: string, source: number | null) {
  const next = new Map(selection.value)
  const key = selectionKey(task, source)
  if (next.has(key)) next.delete(key)
  else next.set(key, { task, source })
  selection.value = next
  ensureBulkTarget()
}

function toggleAll(tasks: string[], source: number | null, checked: boolean) {
  const next = new Map(selection.value)
  for (const task of tasks) {
    const key = selectionKey(task, source)
    if (checked) next.set(key, { task, source })
    else next.delete(key)
  }
  selection.value = next
  ensureBulkTarget()
}

/** The releases every selected ticket can join: those of the tickets' folder, none when they span folders. */
const bulkReleases = computed(() => {
  const folder = folderOfTasks(selectedTaskIds())
  return folder === null ? [] : recordsInFolder(orderedReleases.value, folder)
})

function ensureBulkTarget() {
  const targets = bulkReleases.value
  if (targets.some((release) => String(release.id) === bulkTarget.value)) return
  const planned = releases.value.find((release) => release.state === 'planned' && targets.includes(release))
  const target = planned ?? targets[0]
  bulkTarget.value = target ? String(target.id) : ''
}

function clearSelection() {
  selection.value = new Map()
}

/** Drop selections whose ticket was archived or left the section it was selected in. */
function pruneSelection() {
  const present = new Set<string>()
  for (const release of releases.value) {
    for (const task of shownTasks(release.id)) if (!task.archived) present.add(selectionKey(task.id, release.id))
  }
  for (const task of backlog.value) present.add(selectionKey(task.id, null))
  const next = new Map([...selection.value].filter(([key]) => present.has(key)))
  if (next.size === selection.value.size) return
  selection.value = next
  ensureBulkTarget()
}

function releaseName(id: number): string {
  return releases.value.find((release) => release.id === id)?.display_name ?? `#${recordId(id)}`
}

type AssignAction = 'add' | 'move' | 'remove'

async function assign(action: AssignAction, release: number, tasks: string[]): Promise<boolean> {
  if (!tasks.length) return false
  const payload = { release, tasks }
  const response = action === 'add' ? await api.releaseAdd(payload) : await api.releaseRemove(payload)
  return announce(action, release, response.modified.length)
}

/** Moves each group of tickets out of the release it was picked in; tickets from the backlog only join. */
async function moveFrom(bySource: Map<number | null, string[]>, release: number): Promise<boolean> {
  const modified = new Set<string>()
  for (const [from, tasks] of bySource) {
    const response =
      from === null ? await api.releaseAdd({ release, tasks }) : await api.releaseMove({ release, from, tasks })
    for (const task of response.modified) modified.add(task)
  }
  return announce('move', release, modified.size)
}

function announce(action: AssignAction, release: number, count: number): boolean {
  const noun = `${count} ticket${count === 1 ? '' : 's'}`
  const name = releaseName(release)
  if (!count) showToast(action === 'remove' ? 'Nothing to remove' : `Already in ${name}`)
  else if (action === 'add') showToast(`Added ${noun} to ${name}`)
  else if (action === 'move') showToast(`Moved ${noun} to ${name}`)
  else showToast(`Removed ${noun} from ${name}`)
  return count > 0
}

async function runAssignment(run: () => Promise<boolean[]>) {
  if (assigning.value) return
  assigning.value = true
  try {
    const changed = await run()
    if (changed.some(Boolean)) {
      clearSelection()
      await refreshAll()
    }
  } catch (error: unknown) {
    showToast(errorMessage(error) || 'Failed to update releases')
    await refreshAll()
  } finally {
    assigning.value = false
  }
}

function selectedTaskIds(): string[] {
  return [...new Set([...selection.value.values()].map((entry) => entry.task))]
}

/** The selected tickets by the section they were selected in; null is the backlog. */
function selectedBySource(): Map<number | null, string[]> {
  const bySource = new Map<number | null, string[]>()
  for (const { task, source } of selection.value.values()) {
    bySource.set(source, [...(bySource.get(source) ?? []), task])
  }
  return bySource
}

function bulkAdd() {
  const target = Number(bulkTarget.value)
  void runAssignment(async () => [await assign('add', target, selectedTaskIds())])
}

function bulkMove() {
  const target = Number(bulkTarget.value)
  const bySource = selectedBySource()
  void runAssignment(async () => [await moveFrom(bySource, target)])
}

function bulkRemove() {
  const bySource = selectedBySource()
  void runAssignment(async () => {
    const changed: boolean[] = []
    for (const [release, tasks] of bySource) {
      if (release !== null) changed.push(await assign('remove', release, tasks))
    }
    return changed
  })
}

// --- Drag and drop: backlog → release adds, release → release moves, release → backlog removes ---

const dragging = ref<{ task: string; source: number | null } | null>(null)
const dropTarget = ref<Section | null>(null)

function onTaskDragStart(event: DragEvent, task: string, source: number | null) {
  dragging.value = { task, source }
  if (event.dataTransfer) {
    event.dataTransfer.effectAllowed = 'move'
    event.dataTransfer.setData('text/plain', task)
  }
}

function onTaskDragEnd() {
  dragging.value = null
  dropTarget.value = null
}

function canDrop(section: Section): boolean {
  const drag = dragging.value
  if (!drag) return false
  if (section === 'backlog') return drag.source !== null
  return drag.source !== section && canHoldTask(section, drag.task)
}

function onDragEnter(section: Section) {
  if (canDrop(section)) dropTarget.value = section
}

function onDragOver(event: DragEvent, section: Section) {
  if (!canDrop(section)) {
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'none'
    return
  }
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
  dropTarget.value = section
}

function onDragLeave(event: DragEvent, section: Section) {
  const current = event.currentTarget as HTMLElement | null
  const related = event.relatedTarget as Node | null
  if (current && related && current.contains(related)) return
  if (dropTarget.value === section) dropTarget.value = null
}

function onDrop(section: Section) {
  const drag = dragging.value
  const allowed = canDrop(section)
  dragging.value = null
  dropTarget.value = null
  if (!drag || !allowed) return
  if (section === 'backlog') {
    const source = drag.source
    if (source === null) return
    void runAssignment(async () => [await assign('remove', source, [drag.task])])
  } else if (drag.source === null) {
    void runAssignment(async () => [await assign('add', section, [drag.task])])
  } else {
    void runAssignment(async () => [await moveFrom(new Map([[drag.source, [drag.task]]]), section)])
  }
}

// --- Mark released / reopen ---

const lifecycleBusy = ref<number | null>(null)

async function markReleased(release: ReleaseListItem) {
  if (lifecycleBusy.value !== null) return
  lifecycleBusy.value = release.id
  try {
    await api.releaseMarkReleased({ release: release.id })
    showToast(`Released ${release.display_name}`)
    await refreshAll()
  } catch (error: unknown) {
    showToast(errorMessage(error) || 'Failed to mark the release released')
  } finally {
    lifecycleBusy.value = null
  }
}

async function reopen(release: ReleaseListItem) {
  if (lifecycleBusy.value !== null) return
  lifecycleBusy.value = release.id
  try {
    await api.releaseReopen({ release: release.id })
    showToast(`Reopened ${release.display_name}`)
    await refreshAll()
  } catch (error: unknown) {
    showToast(errorMessage(error) || 'Failed to reopen the release')
  } finally {
    lifecycleBusy.value = null
  }
}

// --- Create / edit ---

const dialog = reactive({
  open: false,
  mode: 'create' as 'create' | 'edit',
  release: null as ReleaseListItem | null,
  submitting: false,
  error: '',
})
const form = reactive({ version: '', label: '', planned_date: '', released_at: '', notes: '', project: '' })

function fillForm(release: ReleaseListItem | null) {
  form.version = release?.version ?? ''
  form.label = release?.label ?? ''
  form.planned_date = release?.planned_date ?? ''
  form.released_at = toDateInputValue(release?.released_at)
  form.notes = release?.notes ?? ''
}

function openCreate() {
  dialog.mode = 'create'
  dialog.release = null
  dialog.error = ''
  fillForm(null)
  form.project = defaultProject(project.value)
  dialog.open = true
}

function openEdit(release: ReleaseListItem) {
  dialog.mode = 'edit'
  dialog.release = release
  dialog.error = ''
  fillForm(release)
  dialog.open = true
}

function closeDialog() {
  if (dialog.submitting) return
  dialog.open = false
}

/** Fields the user changed; an emptied field is sent as '' to clear it. */
function updatePayload(release: ReleaseListItem): ReleaseUpdateRequest {
  const payload: ReleaseUpdateRequest = { release: release.id }
  const version = form.version.trim()
  if (version !== release.version) payload.version = version
  if (form.label.trim() !== (release.label ?? '')) payload.label = form.label.trim()
  if (form.planned_date !== (release.planned_date ?? '')) payload.planned_date = form.planned_date
  if (form.released_at !== toDateInputValue(release.released_at)) payload.released_at = form.released_at
  if (form.notes.trim() !== (release.notes ?? '').trim()) payload.notes = form.notes.trim()
  return payload
}

async function submitDialog() {
  if (dialog.submitting) return
  const version = form.version.trim()
  if (!version) {
    dialog.error = 'Enter a version, for example 0.15.0.'
    return
  }
  dialog.submitting = true
  dialog.error = ''
  try {
    if (dialog.mode === 'create') {
      const response = await api.releaseCreate(
        {
          version,
          ...(form.label.trim() ? { label: form.label.trim() } : {}),
          ...(form.notes.trim() ? { notes: form.notes.trim() } : {}),
          ...(form.planned_date ? { planned_date: form.planned_date } : {}),
          ...(form.released_at ? { released_at: form.released_at } : {}),
        },
        folderOfProject(form.project),
      )
      showToast(`Created ${response.release.display_name}`)
    } else if (dialog.release) {
      const payload = updatePayload(dialog.release)
      if (Object.keys(payload).length > 1) {
        const response = await api.releaseUpdate(payload)
        showToast(`Saved ${response.release.display_name}`)
      }
    }
  } catch (error: unknown) {
    dialog.submitting = false
    dialog.error = errorMessage(error) || 'Failed to save the release'
    return
  }
  // The save is over: the refresh must not touch a form opened while it runs.
  dialog.submitting = false
  dialog.open = false
  await refreshAll()
}

// --- Delete ---

const deleteDialog = reactive({ open: false, id: 0, name: '', count: 0, submitting: false })

function openDelete(release: ReleaseListItem) {
  deleteDialog.id = release.id
  deleteDialog.name = release.display_name
  deleteDialog.count = release.task_count
  deleteDialog.open = true
}

function closeDelete() {
  if (deleteDialog.submitting) return
  deleteDialog.open = false
}

async function confirmDelete() {
  if (deleteDialog.submitting) return
  deleteDialog.submitting = true
  try {
    await api.releaseDelete({ release: deleteDialog.id })
    showToast(`Deleted ${deleteDialog.name}`)
  } catch (error: unknown) {
    deleteDialog.submitting = false
    showToast(errorMessage(error) || 'Failed to delete the release')
    return
  }
  // As in submitDialog: the refresh must not touch a dialog opened while it runs.
  deleteDialog.submitting = false
  deleteDialog.open = false
  await refreshAll()
}

// --- Live updates ---

let sse: ReturnType<typeof useSse> | null = null
let disposed = false

// DEV-1365: a task event asks where just the changed tickets stand and patches
// their rows; only a change of what a release or the shown backlog page holds
// reloads the page.
const taskEvents = createTaskEventBatch(async ({ ids, full }) => {
  if (disposed) return
  if (full || !(await patchTaskRows(ids))) {
    gapRetry.reset()
    await refreshAll()
  }
})
/** Whether an `ids=` answer that could not rebuild the backlog page is asked again. */
const gapRetry = createGapRetry()

function isDone(task: TaskDTO | undefined): boolean {
  return Boolean(task?.task_state?.is_done)
}

/**
 * The shown backlog page rebuilt from where the named tickets now stand, or
 * null when part of it is unknown. The backlog sorts recently changed tickets
 * first, so a change moves its ticket; the rows that did not change keep their
 * order, so between the first and the last of them on the page every position
 * is known: theirs in order, with the changed tickets at their positions.
 */
function rebuildBacklogPage(
  rows: TaskDTO[],
  changed: Set<string>,
  positions: Map<string, number>,
  fresh: Map<string, TaskDTO>,
  total: number,
): TaskDTO[] | null {
  const offset = backlogOffset.value
  const size = Math.min(pageSize.value, total - offset)
  if (size < 0 || (size === 0 && offset > 0)) return null
  const at = new Map<number, TaskDTO>()
  for (const [id, position] of positions) {
    const row = fresh.get(id)
    if (changed.has(id) && row) at.set(position, row)
  }
  const kept = rows.filter((row) => !changed.has(row.id.toUpperCase()))
  const first = kept.length ? positions.get(kept[0]?.id.toUpperCase() ?? '') : undefined
  const last = kept.length ? positions.get(kept[kept.length - 1]?.id.toUpperCase() ?? '') : undefined
  if (kept.length) {
    if (first === undefined || last === undefined) return null
    let next = 0
    for (let position = first; position <= last; position += 1) {
      if (at.has(position)) continue
      const row = kept[next++]
      if (!row) return null
      at.set(position, fresh.get(row.id.toUpperCase()) ?? row)
    }
    if (next !== kept.length) return null
  }
  const page: TaskDTO[] = []
  for (let position = offset; position < offset + size; position += 1) {
    const row = at.get(position)
    if (!row) return null
    page.push(row)
  }
  return page
}

/**
 * Patch the loaded rows of `ids` with one request. False when a ticket joined
 * or left a release, turned done or reopened, the shown backlog page cannot be
 * rebuilt from the answer, or the request failed: the page then reloads.
 */
async function patchTaskRows(ids: string[]): Promise<boolean> {
  // A running reload may read these tickets before they changed: ask after it.
  const askLater = () => {
    for (const id of ids) taskEvents.add(id)
    return true
  }
  if (busy.value) return askLater()
  if (!backlogLoaded.value) return false
  const generation = loadGeneration
  const rows = backlog.value
  const changed = new Set(ids.map((id) => id.toUpperCase()))
  // The first and last unchanged row anchor the shown page.
  const kept = rows.filter((row) => !changed.has(row.id.toUpperCase())).map((row) => row.id)
  const named = new Set([...ids, ...kept.slice(0, 1), ...kept.slice(-1)])
  let response: ReleaseBacklogResponse
  try {
    response = await api.releaseBacklog({
      ids: [...named].join(','),
      ...(project.value ? { project: project.value } : {}),
    })
  } catch {
    return false
  }
  if (disposed) return true
  if (generation !== loadGeneration || busy.value || backlog.value !== rows) return askLater()
  const fresh = new Map((response.named ?? []).map((task) => [task.id.toUpperCase(), task]))
  const positions = new Map(Object.entries(response.positions ?? {}).map(([id, at]) => [id.toUpperCase(), at]))
  const loadedRows = [...rows, ...Object.values(releaseTasks.value).flat()]
  for (const id of ids) {
    const task = fresh.get(id.toUpperCase())
    const loaded = loadedRows.find((row) => row.id === id)
    if (!task) {
      if (loaded) return false
      continue
    }
    const held = Object.entries(releaseTasks.value)
      .filter(([, releaseRows]) => releaseRows.some((row) => row.id === id))
      .map(([release]) => Number(release))
      .sort((a, b) => a - b)
    const now = (task.releases ?? []).map((release) => taskRecordKey(id, release)).sort((a, b) => a - b)
    if (now.join(',') !== held.join(',')) return false
    if (loaded && isDone(loaded) !== isDone(task)) return false
  }
  const page = rebuildBacklogPage(rows, changed, positions, fresh, response.total)
  if (!page) {
    // A ticket the server changed before its event arrived breaks the
    // rebuild: ask again with the events that came meanwhile.
    return gapRetry.again(ids.length) && askLater()
  }
  gapRetry.reset()
  const patch = (releaseRows: TaskDTO[]) => releaseRows.map((row) => fresh.get(row.id.toUpperCase()) ?? row)
  releaseTasks.value = Object.fromEntries(
    Object.entries(releaseTasks.value).map(([release, releaseRows]) => [release, patch(releaseRows)]),
  )
  backlog.value = page
  backlogTotal.value = response.total
  pruneSelection()
  return true
}

onMounted(() => {
  sse = useSse(
    '/api/events',
    { kinds: 'release_changed,task_created,task_updated,task_deleted' },
    { onReconnect: () => taskEvents.reloadAll() },
  )
  sse.on('release_changed', () => taskEvents.reloadAll())
  for (const kind of ['task_created', 'task_updated', 'task_deleted']) {
    sse.on(kind, (event) => {
      if (kind === 'task_deleted') taskEvents.reloadAll()
      else taskEvents.add(eventTaskId(event))
    })
  }
  void refreshProjects()
  void refreshAll()
})

onUnmounted(() => {
  disposed = true
  taskEvents.stop()
  sse?.close()
})
</script>

<style scoped>
.releases-create {
  font-weight: 600;
  gap: var(--space-2, 0.5rem);
}

.releases-bulk {
  position: sticky;
  top: var(--space-2, 0.5rem);
  z-index: var(--z-popover, 20);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
  padding: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
}

.releases-bulk__count {
  font-weight: 600;
}

.releases-bulk__target {
  min-width: 160px;
  max-width: 100%;
}

.releases-bulk__actions {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2, 0.5rem);
}

.releases-filters {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}

.releases-filters__search {
  flex: 0 1 28rem;
  min-width: 0;
}

.releases-no-match {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  padding: var(--space-3, 0.75rem) var(--space-4, 1rem);
}

.releases-error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2, 0.5rem);
  padding: var(--space-3, 0.75rem) var(--space-4, 1rem);
  border-left: 4px solid var(--color-danger);
}

.release-tasks-error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2, 0.5rem);
  margin-top: 12px;
  padding: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
  border-left: 4px solid var(--color-danger);
}

.release-tasks-error > span {
  flex: 1 1 200px;
  min-width: 0;
  overflow-wrap: anywhere;
}

.release-tasks-error__stale {
  display: block;
}

.releases-stack {
  gap: 12px;
  width: 100%;
}

.release-group {
  position: relative;
  min-width: 0;
  transition:
    border-color var(--duration-med) var(--ease-standard),
    background var(--duration-med) var(--ease-standard);
}

.release-group--drop {
  border: 1px dashed var(--color-accent);
  background: color-mix(in oklab, var(--color-accent) 10%, transparent);
}

.group-header {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
}

.collapse-btn {
  border: none;
  background: transparent;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: var(--control-height);
  height: var(--control-height);
  flex: 0 0 auto;
  align-self: flex-start;
  cursor: pointer;
  color: inherit;
}

.group-title {
  display: flex;
  flex: 1 1 160px;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.group-title__heading {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  min-width: 0;
}

.group-title h2 {
  margin: 0;
  font-size: var(--text-lg, 1.125rem);
  overflow-wrap: anywhere;
}

.group-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 18px;
  align-items: center;
}

.meta-item {
  display: inline-flex;
  align-items: baseline;
  gap: 6px;
  padding: 2px 0;
  font-size: var(--text-sm, 0.875rem);
  min-width: 0;
}

.meta-label {
  font-size: var(--text-xs, 0.75rem);
  letter-spacing: 0.08em;
  text-transform: uppercase;
  color: color-mix(in oklab, var(--color-muted) 90%, transparent);
}

.meta-value {
  font-weight: 600;
  color: var(--color-fg, var(--fg));
}

.meta-item--danger .meta-value {
  color: var(--color-danger-strong);
}

.meta-value--truncate {
  display: inline-block;
  max-width: clamp(140px, 30vw, 320px);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  vertical-align: bottom;
}

.release-progress-block {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 4px;
  margin-left: auto;
  min-width: 120px;
}

.group-count {
  font-size: var(--text-sm, 0.875rem);
  color: var(--color-muted);
  white-space: nowrap;
}

.release-progress {
  width: 120px;
  height: 6px;
  border-radius: var(--radius-pill);
  background: color-mix(in oklab, var(--color-muted) 22%, transparent);
  overflow: hidden;
}

.release-progress__bar {
  display: block;
  height: 100%;
  background: var(--color-success);
  border-radius: inherit;
}

.group-actions {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
  align-items: center;
  justify-content: flex-end;
}

.group-body {
  margin-top: 12px;
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}

.empty-placeholder {
  margin: 0;
}

.badge {
  display: inline-flex;
  align-items: center;
  padding: 0.15rem 0.45rem;
  border-radius: var(--radius-pill);
  font-size: var(--text-xs, 0.75rem);
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.badge--info {
  background: color-mix(in oklab, var(--color-accent) 18%, transparent);
  color: var(--color-accent-strong);
}

.badge--danger {
  background: color-mix(in oklab, var(--color-danger) 18%, transparent);
  color: var(--color-danger-strong);
}

.badge--success {
  background: color-mix(in oklab, var(--color-success) 18%, transparent);
  color: var(--color-success-strong);
}

.release-delete-button:hover {
  background: color-mix(in oklab, var(--color-danger) 18%, transparent);
  color: var(--color-danger);
  border-color: color-mix(in oklab, var(--color-danger) 45%, transparent);
}

.release-form {
  gap: var(--space-4, 1rem);
}

.release-form__header {
  justify-content: space-between;
  align-items: flex-start;
  gap: var(--space-3, 0.75rem);
}

.release-form__header h2 {
  margin: 0;
}

.release-form__grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
}

.release-form__field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.release-form__field .input {
  box-sizing: border-box;
  width: 100%;
  min-width: 0;
}

.release-form__error {
  margin: 0;
  color: var(--color-danger-strong);
}

.release-form__footer {
  gap: 8px;
  flex-wrap: wrap;
}

@media (max-width: 720px) {
  .group-actions {
    width: 100%;
    justify-content: flex-start;
  }

  .release-progress-block {
    align-items: flex-start;
    margin-left: 0;
    width: 100%;
  }

  .release-progress {
    width: 100%;
  }
}

@media (max-width: 460px) {
  .release-form__grid {
    grid-template-columns: 1fr;
  }
}
</style>
