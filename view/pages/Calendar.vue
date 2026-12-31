<template>
  <section class="col" style="gap: 16px">
    <PageHeader
      clear-label="Clear filters"
      :can-clear="hasFilters"
      reload-label="Refresh calendar data"
      :reloading="loadingTasks"
      @clear="clearFilters"
      @reload="refreshAll"
    >
      <template #title>
        Calendar
        <span v-if="project" class="muted app-page-header__project" :title="projectLabel(project)"
          >— {{ projectName(project) }}</span
        >
      </template>
      <template #view>
        <ColumnsMenu
          :open="fieldsMenuOpen"
          :options="calendarHoverFieldOptions"
          :is-visible="isCalendarHoverFieldVisible"
          :set-visible="setCalendarHoverFieldVisible"
          label="Hover card fields"
          @update:open="fieldsMenuOpen = $event"
          @reset="resetCalendarHoverFields"
        >
          <template #trigger="{ open, toggle }">
            <UiButton
              class="responsive-action"
              type="button"
              aria-label="Configure hover fields"
              title="Choose which fields appear on hover"
              :aria-expanded="open"
              @click="toggle"
            >
              <IconGlyph name="list" aria-hidden="true" />
              <span class="responsive-action__label">Fields</span>
            </UiButton>
          </template>
        </ColumnsMenu>
        <UiButton
          class="toggle-sprints"
          :class="{ active: showSprints }"
          :aria-pressed="showSprints ? 'true' : 'false'"
          @click="toggleSprints"
        >
          Sprint schedule
        </UiButton>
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
        :enable-due-soon="false"
        :enable-recent="false"
        :value="filterPayload"
        storage-key="lotar.calendar.filter"
        emit-project-key
        :show-order="false"
        @update:value="onFilterUpdate"
      >
        <template #actions>
          <div class="row calendar-month-nav">
            <UiButton icon-only aria-label="Previous month" @click="prevMonth">
              <IconGlyph name="chevron-left" />
            </UiButton>
            <div class="month-picker" ref="monthPickerRef">
              <UiButton
                type="button"
                class="month-picker__trigger"
                :aria-expanded="monthPickerOpen ? 'true' : 'false'"
                aria-haspopup="dialog"
                @click="toggleMonthPicker"
              >
                {{ monthLabel }}
              </UiButton>
              <div v-if="monthPickerOpen" class="month-picker__popover" role="dialog" aria-label="Pick month and year">
                <div class="month-picker__year-row">
                  <UiButton icon-only type="button" aria-label="Previous year" @click="stepPickerYear(-1)">
                    <IconGlyph name="chevron-left" />
                  </UiButton>
                  <strong class="month-picker__year">{{ pickerYear }}</strong>
                  <UiButton icon-only type="button" aria-label="Next year" @click="stepPickerYear(1)">
                    <IconGlyph name="chevron-right" />
                  </UiButton>
                </div>
                <div class="month-picker__grid">
                  <button
                    v-for="(label, idx) in monthNames"
                    :key="label"
                    type="button"
                    class="month-picker__month"
                    :class="{
                      active: pickerYear === cursor.getFullYear() && idx === cursor.getMonth(),
                      current: pickerYear === today.getFullYear() && idx === today.getMonth(),
                    }"
                    @click="selectPickerMonth(idx)"
                  >
                    {{ label }}
                  </button>
                </div>
              </div>
            </div>
            <UiButton icon-only aria-label="Next month" @click="nextMonth">
              <IconGlyph name="chevron-right" />
            </UiButton>
            <UiButton @click="goToday">Today</UiButton>
          </div>
        </template>
      </FilterBar>
    </div>

    <div v-if="initialLoading" style="margin: 12px 0"><UiLoader>Loading calendar…</UiLoader></div>

    <template v-else>
      <div v-if="loadError" class="card refresh-error" role="alert">
        <span class="refresh-error__message">Calendar refresh failed: {{ loadError }}</span>
        <UiButton variant="ghost" type="button" :disabled="loadingTasks" @click="refreshAll">Retry</UiButton>
      </div>
      <div class="calendar">
        <div class="grid header">
          <div v-for="d in weekDays" :key="d" class="cell head">{{ d }}</div>
        </div>
        <Transition :name="`calendar-slide-${monthSlideDirection}`" mode="out-in">
          <div class="grid body" :key="monthKey">
            <div
              v-for="(cell, idx) in cells"
              :key="cell.dateKey || idx"
              class="cell day"
              :class="{ other: !cell.inMonth, today: isTodayCell(cell.date) }"
              :data-date="cell.dateKey"
            >
              <div class="date">{{ cell.date.getDate() }}</div>
              <div v-if="showSprints && cell.sprints.length" class="sprints">
                <div
                  v-for="sprint in cell.sprints"
                  :key="`${sprint.id}-${cell.dateKey}`"
                  class="sprint-pill"
                  :class="{
                    'partial-start': !sprint.isStart,
                    'partial-end': !sprint.isEnd,
                    'dim-before': sprint.beforeActualStart,
                    'dim-after': sprint.afterActualEnd,
                    'actual-end': sprint.isActualEnd,
                  }"
                  :style="{ '--sprint-color': sprintColorForState(sprint.state) }"
                  :data-sprint-id="sprint.id"
                  :data-sprint-state="sprint.state"
                  :data-actual-phase="
                    sprint.afterActualEnd ? 'after-end' : sprint.beforeActualStart ? 'before-start' : 'active'
                  "
                  :title="formatSprintTooltip(sprint)"
                >
                  <span class="sprint-pill__label">{{ sprint.label }}</span>
                </div>
              </div>
              <div v-if="cell.releases.length" class="releases">
                <RouterLink
                  v-for="release in cell.releases"
                  :key="`release-${release.id}-${cell.dateKey}`"
                  to="/releases"
                  class="release-pill"
                  :class="`release-pill--${release.kind}`"
                  :data-release-id="release.id"
                  :title="release.title"
                >
                  <span class="sprint-pill__label">{{ release.label }}</span>
                </RouterLink>
              </div>
              <TransitionGroup v-measured="{ day: cell.dateKey }" name="task-list" tag="ul" class="tasks">
                <li
                  v-for="t in cell.tasks.slice(0, visibleCountFor(cell))"
                  :key="t.id"
                  v-measured="{ ticket: t.id }"
                  class="task-item"
                  :class="taskStateClass(t)"
                  role="button"
                  tabindex="0"
                  @click="openTask(t.id)"
                  @keydown.enter.prevent="openTask(t.id)"
                  @keydown.space.prevent="openTask(t.id)"
                >
                  <TaskHoverCard
                    :task="t"
                    :fields="calendarHoverFieldMap"
                    teleport-to-body
                    :placement="idx % 7 > 3 ? 'right' : 'left'"
                  >
                    <div class="task-inline">
                      <AttachmentTile
                        v-for="thumb in asList(chipAttachment(t))"
                        :key="thumb.path"
                        class="task-inline__thumb"
                        :attachment="thumb"
                        :size="16"
                      />
                      <span class="id">{{ t.id }}</span>
                      <span class="title">{{ shortTitle(t.title) }}</span>
                      <span v-if="taskStateLabel(t)" class="sr-only">{{ taskStateLabel(t) }}</span>
                    </div>
                  </TaskHoverCard>
                  <FeatureSlot name="task-badge" :task-id="t.id" class="calendar-agent" />
                </li>
                <li
                  v-if="hiddenCountFor(cell) > 0"
                  key="__more__"
                  class="muted more"
                  role="button"
                  tabindex="0"
                  :aria-label="moreTicketsLabel(hiddenCountFor(cell))"
                  @click="openDay(cell.date)"
                  @keydown.enter.prevent="openDay(cell.date)"
                  @keydown.space.prevent="openDay(cell.date)"
                >
                  <span class="more__label">{{ moreTicketsLabel(hiddenCountFor(cell)) }}</span>
                  <span class="more__count">+{{ hiddenCountFor(cell) }}</span>
                </li>
                <li key="__add__" class="cell-add" :data-date="cell.dateKey">
                  <button
                    type="button"
                    class="cell-add__btn"
                    :aria-label="`Add task due ${cell.dateKey}`"
                    :title="`Add task due ${cell.dateKey}`"
                    @click="openCreateOnDate(cell.dateKey)"
                  >
                    + Add task
                  </button>
                </li>
              </TransitionGroup>
            </div>
          </div>
        </Transition>
      </div>
    </template>

    <UiModal :open="dayDialogOpen" aria-label="Day tasks" size="sm" @close="closeDayDialog">
      <header
        class="calendar-day-dialog__header row"
        style="justify-content: space-between; align-items: center; gap: 8px"
      >
        <strong>{{ dayDialogTitle }}</strong>
        <UiButton icon-only type="button" aria-label="Close" title="Close" @click="closeDayDialog">
          <IconGlyph name="close" />
        </UiButton>
      </header>
      <div class="calendar-day-dialog__body">
        <ul class="calendar-day-dialog__list">
          <li
            v-for="t in dayDialogTasks"
            :key="t.id"
            class="calendar-day-dialog__item"
            :class="taskStateClass(t)"
            role="button"
            tabindex="0"
            @click="openTaskFromDialog(t.id)"
            @keydown.enter.prevent="openTaskFromDialog(t.id)"
            @keydown.space.prevent="openTaskFromDialog(t.id)"
          >
            <TaskHoverCard :task="t" :fields="calendarHoverFieldMap" teleport-to-body placement="left" block>
              <div class="calendar-day-dialog__inline">
                <span class="id">{{ t.id }}</span>
                <span class="title">{{ t.title }}</span>
                <span v-if="taskStateLabel(t)" class="sr-only">{{ taskStateLabel(t) }}</span>
              </div>
            </TaskHoverCard>
            <FeatureSlot name="task-badge" :task-id="t.id" label class="calendar-agent" />
          </li>
        </ul>
      </div>
    </UiModal>
  </section>
</template>

<script setup lang="ts">
import { isComposingKey } from '../utils/inputComposition'
import { asList } from '../utils/lookup'
import { useProjectNames } from '../composables/useProjectNames'
import PageHeader from '../components/PageHeader.vue'
import { computed, onMounted, onUnmounted, ref, shallowReactive, shallowRef, watch, type Directive } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import type { TaskDTO } from '../api/types'
import ColumnsMenu from '../components/ColumnsMenu.vue'
import FilterBar from '../components/FilterBar.vue'
import IconGlyph from '../components/IconGlyph.vue'
import FeatureSlot from '../features/FeatureSlot'
import AttachmentTile from '../components/AttachmentTile.vue'
import TaskHoverCard from '../components/TaskHoverCard.vue'
import { firstPreviewImage, taskAttachments } from '../utils/taskAttachments'
import UiButton from '../components/UiButton.vue'
import UiLoader from '../components/UiLoader.vue'
import UiModal from '../components/UiModal.vue'
import { useCompletionPolicy } from '../composables/useCompletionPolicy'
import { useConfig } from '../composables/useConfig'
import { useFilterOptions } from '../composables/useFilterOptions'
import { useColumns } from '../composables/useColumns'
import { buildServerFilter, useProjectFilterSync } from '../composables/useFilterBuilder'
import { useProjects } from '../composables/useProjects'
import { useSprintFormatting } from '../composables/useSprintFormatting'
import { useSprints, useSprintFilterOptions } from '../composables/useSprints'
import { useReleaseFilterOptions, useReleases } from '../composables/useReleases'
import { useTaskPanelController } from '../composables/useTaskPanelController'
import { useTaskStore, type TaskQueryHandle } from '../composables/useTaskStore'
import { parseTaskDate, startOfLocalDay, toDateKey } from '../utils/date'
import { filtersFromQuery } from '../utils/overlayQuery'
import { folderOfProject, recordsInFolder } from '../utils/recordFolders'
import { buildSprintSchedule, type SprintCalendarDayEntry } from '../utils/sprintCalendar'

const { projectName, projectLabel } = useProjectNames()
const route = useRoute()
const router = useRouter()
const { refresh: refreshProjects } = useProjects()
const store = useTaskStore()
// DEV-65: read the calendar's keyed query so other consumers cannot
// overwrite its results, and SSE-triggered authoritative refreshes keep this
// membership current while mounted.
const calendarQuery = shallowRef<TaskQueryHandle | null>(null)
let activeQueryHandle: TaskQueryHandle | null = null
/** Switch to `handle` unless a query with its key is already active; returns the active query. */
function adoptQuery(handle: TaskQueryHandle): TaskQueryHandle {
  if (activeQueryHandle?.key === handle.key) return activeQueryHandle
  activeQueryHandle?.release()
  activeQueryHandle = handle
  handle.retain()
  calendarQuery.value = handle
  return handle
}
const loadingTasks = computed(() => calendarQuery.value?.status.value === 'loading')
const loadError = computed(() => calendarQuery.value?.error.value ?? null)
// Per-current-handle first load: the full-page loader covers the loading and
// queued-idle phases of a key without a snapshot. Background refreshes
// (SSE/live invalidation) of an established key keep the grid mounted.
const initialLoading = computed(() => {
  const query = calendarQuery.value
  if (!query || query.hasSnapshot.value || query.error.value) return false
  return query.status.value === 'loading' || query.status.value === 'idle'
})
const { sprints: sprintList, refresh: refreshSprints } = useSprints()
const sprintFilterOptions = useSprintFilterOptions(sprintList)
const { releases: releaseList } = useReleases()
const releaseFilterOptions = useReleaseFilterOptions(releaseList)
const { openTaskPanel } = useTaskPanelController()
const {
  statuses,
  blockedStatuses,
  priorities,
  types,
  offeredCustomFields: availableCustomFields,
  refresh: refreshConfig,
  scope: configScope,
  tags: configuredTags,
  members,
  versionFields,
} = useConfig()
const completion = useCompletionPolicy()
const { sprintColorForState } = useSprintFormatting(sprintList)

// Initialize from the route at setup so the FilterBar's first emit echoes the
// real project instead of a transient empty value that would strip ?project=
// from the URL before onMounted runs.
const project = ref<string>(route.query.project ? String(route.query.project) : '')
const filterOptions = useFilterOptions(
  () => calendarQuery.value?.tasks.value ?? [],
  () => project.value,
  {
    scope: () => configScope.value,
    tags: () => configuredTags.value,
    members: () => members.value,
    versionFields: () => versionFields.value,
  },
)
// The month and sprint schedule come from the address at setup too: Next pressed while the page still loads
// starts from them.
const cursor = ref<Date>(monthFromQuery(route.query.month)) // month cursor
const monthKey = computed(() => `${cursor.value.getFullYear()}-${String(cursor.value.getMonth() + 1).padStart(2, '0')}`)
const monthSlideDirection = ref<'forward' | 'backward'>('forward')
const showSprints = ref(route.query.sprints === '1')
const filter = ref<Record<string, string>>(typeof route.query.q === 'string' ? { q: route.query.q } : {})
const filterBarRef = ref<{ clear?: () => void } | null>(null)
const filterPayload = computed(() => ({
  ...filter.value,
  ...(project.value || Object.prototype.hasOwnProperty.call(route.query, 'project') ? { project: project.value } : {}),
}))

const dayDialogOpen = ref(false)
const dayDialogDate = ref<Date | null>(null)
const dayDialogTasks = ref<TaskDTO[]>([])

const dayDialogTitle = computed(() => {
  const d = dayDialogDate.value
  if (!d) return 'Tasks'
  return d.toLocaleDateString(undefined, { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' })
})

function closeDayDialog() {
  dayDialogOpen.value = false
}

function openTaskFromDialog(id: string) {
  closeDayDialog()
  openTask(id)
}

const DEFAULT_CALENDAR_HOVER_FIELDS: Record<string, boolean> = {
  id: true,
  title: true,
  status: true,
  priority: true,
  task_type: false,
  reporter: true,
  assignee: true,
  effort: false,
  tags: true,
  sprints: true,
  due_date: true,
  modified: true,
  attachments: true,
}

/** The image (or first file) shown on a day chip, when the Attachments field is on. */
function chipAttachment(task: TaskDTO) {
  if (!calendarHoverFields.isVisible('attachments')) return null
  return firstPreviewImage(task) ?? taskAttachments(task)[0] ?? null
}

const calendarHoverFields = useColumns({
  storagePrefix: 'lotar.calendarHoverFields',
  defaultVisible: Object.entries(DEFAULT_CALENDAR_HOVER_FIELDS)
    .filter(([, on]) => on)
    .map(([key]) => key),
})

const calendarHoverFieldOptions = computed(() => calendarHoverFields.fieldOptions.value)
const isCalendarHoverFieldVisible = (key: string) => calendarHoverFields.isVisible(key)
const setCalendarHoverFieldVisible = (key: string, event: Event) => calendarHoverFields.toggleColumn(key, event)
const resetCalendarHoverFields = () => calendarHoverFields.resetColumns()
const calendarHoverFieldMap = computed<Record<string, boolean>>(() => {
  const map: Record<string, boolean> = {}
  for (const opt of calendarHoverFieldOptions.value) {
    map[opt.key] = isCalendarHoverFieldVisible(opt.key)
  }
  return map
})

watch(availableCustomFields, (keys) => calendarHoverFields.setCustomFieldKeys(keys), { immediate: true })

watch(project, (next) => calendarHoverFields.setProjectKey(next), { immediate: true })

const fieldsMenuOpen = ref(false)

// How many chips fit a day follows from the measured sizes of its list and its chips: a chip's height
// depends on the width (the ID wraps on a phone) and on its badge.
interface Size {
  width: number
  height: number
}
const daySizes = shallowReactive(new Map<string, Size>())
const chipSizes = shallowReactive(new Map<string, Size>())

/** The smallest chip. Used for a chip not measured at this width: it renders, is measured, then may go. */
const MIN_CHIP_PX = 26
/** These two match `.tasks` and `.more` in the styles below. */
const CHIP_GAP_PX = 4
const MORE_ROW_PX = 24
const DEFAULT_TASK_ROWS = 5

type MeasuredAs = { day: string } | { ticket: string }
const measuredAs = new WeakMap<Element, MeasuredAs>()
const sizeObserver =
  typeof ResizeObserver === 'undefined'
    ? undefined
    : new ResizeObserver((entries) => {
        for (const { target } of entries) {
          const as = measuredAs.get(target)
          const { width, height } = target.getBoundingClientRect()
          // Without a size it is hidden or on its way out; the last real size still counts.
          if (!as || width <= 0) continue
          if ('day' in as) daySizes.set(as.day, { width, height })
          else chipSizes.set(as.ticket, { width, height })
        }
      })
const vMeasured: Directive<Element, MeasuredAs> = {
  mounted(el, { value }) {
    measuredAs.set(el, value)
    sizeObserver?.observe(el)
  },
  unmounted(el) {
    sizeObserver?.unobserve(el)
  },
}

function chipHeight(id: string, width: number) {
  const size = chipSizes.get(id)
  return size && Math.abs(size.width - width) < 1 ? size.height : MIN_CHIP_PX
}

function visibleCountFor(cell: { dateKey: string; tasks: TaskDTO[] }) {
  const room = daySizes.get(cell.dateKey)
  if (!room) return cell.tasks.length <= DEFAULT_TASK_ROWS ? cell.tasks.length : DEFAULT_TASK_ROWS - 1
  let used = 0
  let besideMoreRow = 0
  for (const [index, task] of cell.tasks.entries()) {
    used += chipHeight(task.id, room.width) + (index ? CHIP_GAP_PX : 0)
    if (used > room.height) return besideMoreRow
    if (used + CHIP_GAP_PX + MORE_ROW_PX <= room.height) besideMoreRow = index + 1
  }
  return cell.tasks.length
}

function hiddenCountFor(cell: { dateKey: string; tasks: TaskDTO[] }) {
  return Math.max(0, cell.tasks.length - visibleCountFor(cell))
}

function moreTicketsLabel(count: number) {
  return count === 1 ? '1 more ticket' : `${count} more tickets`
}

function handleCalendarPopoverClick(event: MouseEvent) {
  const target = event.target as Node | null
  if (!target) return
  if (monthPickerOpen.value && monthPickerRef.value && !monthPickerRef.value.contains(target)) {
    monthPickerOpen.value = false
  }
}
const {
  hasFilters,
  onFilterUpdate,
  clearFilters: clearFiltersAction,
} = useProjectFilterSync(project, filter, {
  onProjectChange: syncProjectRoute,
})

const weekDays = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']

function syncProjectRoute(nextProject: string) {
  const desired = nextProject || ''
  const current = typeof route.query.project === 'string' ? route.query.project : ''
  if (current === desired) return
  // `project` still holds the previous one here: the filter bar's change reaches it after this call.
  pushRoute(desired)
}

function clearFilters() {
  clearFiltersAction(filterBarRef)
}

const monthLabel = computed(() => cursor.value.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }))

function startOfMonth(d: Date) {
  return new Date(d.getFullYear(), d.getMonth(), 1)
}
function endOfMonth(d: Date) {
  return new Date(d.getFullYear(), d.getMonth() + 1, 0)
}
function startOfGrid(d: Date) {
  const s = startOfMonth(d)
  const w = s.getDay()
  return new Date(s.getFullYear(), s.getMonth(), 1 - w)
}
function endOfGrid(d: Date) {
  const e = endOfMonth(d)
  const w = e.getDay()
  return new Date(e.getFullYear(), e.getMonth(), e.getDate() + (6 - w))
}
/** On a hub, the sprints and releases the picked project's tickets can be in. */
const inProjectFolder = <T extends { id: number }>(records: T[]) =>
  recordsInFolder(records, folderOfProject(project.value))

const sprintSchedule = computed(() => {
  if (!showSprints.value) return {} as Record<string, SprintCalendarDayEntry[]>
  return buildSprintSchedule(inProjectFolder(sprintList.value), startOfGrid(cursor.value), endOfGrid(cursor.value))
})
// Releases (DEV-393) show on their planned day, and on the day they shipped.
interface ReleaseDayEntry {
  id: number
  label: string
  kind: 'planned' | 'overdue' | 'released'
  title: string
}
const releaseDays = computed(() => {
  const days: Record<string, ReleaseDayEntry[]> = {}
  const add = (value: string | undefined, entry: ReleaseDayEntry) => {
    const parsed = parseTaskDate(value)
    if (parsed) (days[toDateKey(parsed)] ??= []).push(entry)
  }
  for (const release of inProjectFolder(releaseList.value)) {
    if (release.released_at) {
      add(release.released_at, {
        id: release.id,
        label: release.display_name,
        kind: 'released',
        title: `${release.display_name} released`,
      })
    } else {
      add(release.planned_date, {
        id: release.id,
        label: release.display_name,
        kind: release.overdue ? 'overdue' : 'planned',
        title: `${release.display_name} planned${release.overdue ? ' (overdue)' : ''}`,
      })
    }
  }
  return days
})
/** Done or overdue, from the server's task state (the done states are configurable). */
function taskStateLabel(task: TaskDTO): 'Done' | 'Overdue' | null {
  if (completion.isTaskDone(task)) return 'Done'
  return completion.isTaskOverdue(task) ? 'Overdue' : null
}
function taskStateClass(task: TaskDTO) {
  const label = taskStateLabel(task)
  return { 'is-done': label === 'Done', 'is-overdue': label === 'Overdue' }
}
/** Open tickets first: a day shows only a few. The sort is stable, so each group keeps its order. */
function openTasksFirst(tasks: TaskDTO[]) {
  return tasks.sort((a, b) => Number(completion.isTaskDone(a)) - Number(completion.isTaskDone(b)))
}
const cells = computed(() => {
  const start = startOfGrid(cursor.value)
  const end = endOfGrid(cursor.value)
  const days: Array<{
    date: Date
    dateKey: string
    inMonth: boolean
    tasks: TaskDTO[]
    sprints: SprintCalendarDayEntry[]
    releases: ReleaseDayEntry[]
  }> = []
  const month = cursor.value.getMonth()

  // Smart filters (due/recent/needs/assignee) are applied server-side by the
  // hydrate; the calendar indexes the hydrated (query membership) set directly.
  const smartFiltered = calendarQuery.value?.tasks.value ?? []

  // Index tasks by due date for this window
  const byDate: Record<string, TaskDTO[]> = {}
  for (const t of smartFiltered) {
    const due = t.due_date
    if (!due) continue
    const parsed = parseTaskDate(due)
    if (!parsed) continue
    const dueStart = startOfLocalDay(parsed)
    if (dueStart >= start && dueStart <= end) {
      const key = toDateKey(dueStart)
      ;(byDate[key] ||= []).push(t)
    }
  }

  const schedule = sprintSchedule.value

  for (let d = new Date(start); d <= end; d = new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1)) {
    const key = toDateKey(d)
    days.push({
      date: new Date(d),
      dateKey: key,
      inMonth: d.getMonth() === month,
      tasks: openTasksFirst(byDate[key] || []),
      sprints: schedule[key] || [],
      releases: releaseDays.value[key] || [],
    })
  }
  return days
})

async function refreshCalendarTasks(snapshot?: Record<string, string>) {
  const raw = snapshot ?? filter.value
  const { serverFilter } = buildServerFilter(raw, project.value)
  const query = adoptQuery(store.getQuery(serverFilter))
  // Refresh failures surface through the query's error state (loadError).
  await query.refresh()
}

function prevMonth() {
  monthSlideDirection.value = 'backward'
  cursor.value = new Date(cursor.value.getFullYear(), cursor.value.getMonth() - 1, 1)
  pushRoute()
}
function nextMonth() {
  monthSlideDirection.value = 'forward'
  cursor.value = new Date(cursor.value.getFullYear(), cursor.value.getMonth() + 1, 1)
  pushRoute()
}
function goToday() {
  const now = new Date()
  monthSlideDirection.value = now.getTime() >= cursor.value.getTime() ? 'forward' : 'backward'
  cursor.value = now
  pushRoute()
}

const monthPickerOpen = ref(false)
const monthPickerRef = ref<HTMLElement | null>(null)
const pickerYear = ref(cursor.value.getFullYear())
const today = new Date()
const monthNames = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']

function toggleMonthPicker() {
  monthPickerOpen.value = !monthPickerOpen.value
  if (monthPickerOpen.value) pickerYear.value = cursor.value.getFullYear()
}
function stepPickerYear(delta: number) {
  pickerYear.value += delta
}
function selectPickerMonth(monthIndex: number) {
  const next = new Date(pickerYear.value, monthIndex, 1)
  monthSlideDirection.value = next.getTime() >= cursor.value.getTime() ? 'forward' : 'backward'
  cursor.value = next
  monthPickerOpen.value = false
  pushRoute()
}

function isTodayCell(d: Date) {
  const now = new Date()
  return d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth() && d.getDate() === now.getDate()
}

/** The month an address asks for (`YYYY-MM`); without a valid one, the current month. */
function monthFromQuery(value: unknown): Date {
  const match = /^(\d{4})-(0[1-9]|1[0-2])$/.exec(String(value ?? ''))
  return match ? new Date(Number(match[1]), Number(match[2]) - 1, 1) : new Date()
}

function pushRoute(nextProject = project.value) {
  const y = cursor.value.getFullYear()
  const m = String(cursor.value.getMonth() + 1).padStart(2, '0')
  const q: Record<string, string> = { month: `${y}-${m}` }
  if (nextProject) q.project = nextProject
  if (showSprints.value) q.sprints = '1'
  router.push({ path: '/calendar', query: q })
}

function openTask(id: string) {
  openTaskPanel({ taskId: id })
}

function openCreateOnDate(dateKey: string) {
  openTaskPanel({
    taskId: 'new',
    initialProject: project.value || null,
    initialDueDate: dateKey,
    onCreated: () => {
      refreshCalendarTasks().catch((err) => {
        console.warn('Failed to refresh calendar after task creation', err)
      })
    },
  })
}
function openDay(d: Date) {
  const key = toDateKey(d)
  const cell = cells.value.find((c) => c.dateKey === key)
  dayDialogDate.value = new Date(d)
  dayDialogTasks.value = (cell?.tasks || []).slice()
  dayDialogOpen.value = true
}

function toggleSprints() {
  showSprints.value = !showSprints.value
  pushRoute()
}

function shortTitle(title?: string | null) {
  const value = (title || '').trim()
  if (!value) return '(no title)'
  if (value.length <= 48) return value
  return `${value.slice(0, 45).trimEnd()}…`
}

async function refreshAll() {
  await Promise.all([refreshProjects(), refreshSprints(true), refreshConfig(project.value)])
  await refreshCalendarTasks()
}

function formatSprintTooltip(entry: SprintCalendarDayEntry) {
  const startLabel = entry.startDate.toLocaleDateString()
  const endLabel = entry.endDate.toLocaleDateString()
  const parts = [`Planned: ${startLabel} – ${endLabel}`]
  const actualStart = entry.actualStartDate?.toLocaleDateString()
  const actualEnd = entry.actualEndDate?.toLocaleDateString()
  if (actualStart || actualEnd) {
    const actualBits: string[] = []
    if (actualStart) actualBits.push(`start ${actualStart}`)
    if (actualEnd) actualBits.push(`end ${actualEnd}`)
    parts.push(`Actual: ${actualBits.join(', ')}`)
  }
  return `${entry.label} · ${parts.join(' | ')}`
}

let filterDebounce: ReturnType<typeof setTimeout> | null = null

watch(
  filter,
  (value) => {
    if (filterDebounce) clearTimeout(filterDebounce)
    const snapshot = { ...value }
    filterDebounce = setTimeout(() => {
      refreshCalendarTasks(snapshot).catch((err) => {
        console.warn('Failed to refresh calendar after filter change', err)
      })
    }, 150)
  },
  { deep: true },
)

watch(project, async (nextProject, prevProject) => {
  if (nextProject === prevProject) return
  try {
    await refreshConfig(nextProject || undefined)
  } catch (err) {
    console.warn('Failed to refresh calendar config after project change', err)
  }
  try {
    await refreshCalendarTasks()
  } catch (err) {
    console.warn('Failed to refresh calendar after project change', err)
  }
})

onUnmounted(() => {
  sizeObserver?.disconnect()
  if (filterDebounce) {
    clearTimeout(filterDebounce)
    filterDebounce = null
  }
  activeQueryHandle?.release()
  activeQueryHandle = null
  calendarQuery.value = null
  if (typeof window !== 'undefined') {
    window.removeEventListener('click', handleCalendarPopoverClick)
    window.removeEventListener('keydown', onCalendarKey)
  }
})

onMounted(async () => {
  if (typeof window !== 'undefined') {
    window.addEventListener('click', handleCalendarPopoverClick)
    window.addEventListener('keydown', onCalendarKey)
  }
  await Promise.all([refreshProjects(), refreshSprints('recent')])
  await refreshConfig(project.value)
  await refreshCalendarTasks()
})

// The task panel's own keys (DEV-1468) aren't the calendar's: opening or closing a task leaves it alone.
watch(
  () => JSON.stringify(filtersFromQuery(route.query)),
  async () => {
    // On the way to another page its query arrives here before this page unmounts.
    if (route.path !== '/calendar') return
    const r = route.query
    // Before the refreshes below: a push meanwhile writes the month and sprints shown into the address.
    cursor.value = monthFromQuery(r.month)
    showSprints.value = r.sprints === '1'
    const nextProject = r.project ? String(r.project) : ''
    if (nextProject !== project.value) {
      project.value = nextProject
      await refreshConfig(project.value)
      await refreshCalendarTasks()
    }
  },
)

function onCalendarKey(event: KeyboardEvent) {
  if (isComposingKey(event)) return
  if (event.key === 'Escape' && dayDialogOpen.value) {
    closeDayDialog()
  }
  if (event.key === 'Escape' && monthPickerOpen.value) {
    monthPickerOpen.value = false
  }
}

watch(showSprints, (enabled, previous) => {
  if (enabled && !previous) {
    void refreshSprints(true)
  }
})
</script>

<style scoped>
.calendar {
  display: grid;
  gap: 8px;
  position: relative;
  overflow: hidden;
}
.grid {
  display: grid;
  grid-template-columns: repeat(7, 1fr);
  gap: 8px;
}
.cell {
  border: 1px solid var(--border);
  border-radius: var(--radius-base);
  padding: 8px;
  background: var(--bg);
  min-height: 100px;
}
.head {
  text-align: center;
  font-weight: 600;
  color: var(--muted);
  border: none;
  background: transparent;
  min-height: 20px;
}
.day {
  display: flex;
  flex-direction: column;
  min-height: 160px;
  overflow: hidden;
}
.day.other {
  opacity: 0.6;
}
.day.today {
  outline: 2px solid color-mix(in oklab, var(--fg) 30%, transparent);
  outline-offset: 2px;
}
.date {
  font-weight: 600;
  margin-bottom: 6px;
}
.tasks {
  display: flex;
  flex-direction: column;
  gap: 4px;
  list-style: none;
  padding: 0;
  margin: 0;
  flex: 1 1 auto;
  overflow: hidden;
  /* The list takes the room the day has left, never the other way round: tickets don't make a day taller.
     Many sprint and release pills do, so the "more tickets" row always has its place. */
  contain: size;
  min-height: 24px;
}
/* A ticket that no longer fits goes at once: fading out in place it would push the "more" row out. */
.tasks .task-item.task-list-leave-active {
  display: none;
}
.tasks .task-item {
  display: flex;
  align-items: center;
  gap: 6px;
  position: relative;
  cursor: pointer;
  padding: 3px 4px;
  border-radius: var(--radius-md);
  transition:
    background var(--duration-fast) var(--ease-standard),
    box-shadow var(--duration-fast) var(--ease-standard);
  outline: none;
}
.tasks .task-item .task-inline {
  display: grid;
  grid-template-columns: auto 1fr;
  align-items: center;
  gap: 6px;
  width: 100%;
  min-height: 20px;
}
.tasks .task-item .task-inline:has(.task-inline__thumb) {
  grid-template-columns: auto auto 1fr;
}
.tasks .task-item .task-inline__thumb {
  border-radius: var(--radius-sm);
}
.tasks .task-item:hover {
  background: color-mix(in oklab, var(--surface) 82%, transparent);
}
.tasks .task-item:focus-visible {
  box-shadow: var(--focus-ring);
}
.tasks .task-item .id {
  font-size: 11px;
  font-weight: 600;
  color: var(--color-muted);
  flex-shrink: 0;
}
.tasks .task-item .title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  line-height: 1.1;
}
/* Not on the whole item: the agent badge stays readable, and list transitions animate its opacity. */
.is-done .task-inline,
.is-done .calendar-day-dialog__inline {
  opacity: 0.7;
}
.is-done .title {
  color: var(--color-muted);
}
.tasks .task-item.is-overdue .id,
.calendar-day-dialog__item.is-overdue .id,
.is-overdue .title {
  color: var(--color-danger-strong);
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
  white-space: nowrap;
}
.calendar-agent {
  flex: none;
  margin-left: 0;
}
/* A narrow day cell puts the badge on its own line instead of over the ID. */
.tasks .task-item {
  flex-wrap: wrap;
}
.tasks .task-item > :first-child {
  flex: 1 1 60px;
  min-width: 0;
}
.tasks li.more {
  cursor: pointer;
  box-sizing: border-box;
  flex: none;
  height: 24px;
  line-height: 20px;
  padding: 2px 4px;
  border-radius: var(--radius-md);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.tasks li.more:focus-visible {
  box-shadow: var(--focus-ring);
}
.tasks li.more:hover {
  background: color-mix(in oklab, var(--surface) 82%, transparent);
}
.more__count {
  display: none;
}
@media (max-width: 640px) {
  .more__label {
    display: none;
  }
  .more__count {
    display: inline;
  }
  .tasks li.more {
    padding-inline: 2px;
    font-size: 12px;
  }
}
.toggle-sprints.active {
  background: color-mix(in oklab, var(--accent) 20%, transparent);
  border-color: color-mix(in oklab, var(--accent) 35%, transparent);
}
.sprints {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-bottom: 6px;
}
.sprint-pill {
  --_color: var(--sprint-color, var(--color-muted));
  background: color-mix(in oklab, var(--_color) 20%, transparent);
  border: 1px solid color-mix(in oklab, var(--_color) 40%, transparent);
  color: color-mix(in oklab, var(--_color) 70%, var(--color-fg) 30%);
  font-size: 11px;
  padding: 2px 8px;
  border-radius: var(--radius-pill);
  display: flex;
  align-items: center;
  min-height: 18px;
}
.sprint-pill.dim-before,
.sprint-pill.dim-after {
  opacity: 0.55;
}
.sprint-pill.actual-end {
  position: relative;
}
.sprint-pill.actual-end::after {
  content: '';
  width: 6px;
  height: 6px;
  border-radius: 50%;
  margin-left: 6px;
  background: color-mix(in oklab, var(--_color) 85%, var(--color-bg));
  box-shadow: 0 0 0 1px color-mix(in oklab, var(--_color) 70%, transparent);
}
.sprint-pill.partial-start {
  border-top-left-radius: var(--radius-sm);
  border-bottom-left-radius: var(--radius-sm);
}
.sprint-pill.partial-end {
  border-top-right-radius: var(--radius-sm);
  border-bottom-right-radius: var(--radius-sm);
}
.releases {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-bottom: 6px;
}
.release-pill {
  --_color: var(--color-accent);
  background: color-mix(in oklab, var(--_color) 16%, transparent);
  border: 1px dashed color-mix(in oklab, var(--_color) 55%, transparent);
  color: color-mix(in oklab, var(--_color) 70%, var(--color-fg) 30%);
  font-size: 11px;
  padding: 2px 8px;
  border-radius: var(--radius-sm);
  display: flex;
  align-items: center;
  min-height: 18px;
  text-decoration: none;
}
.release-pill--released {
  --_color: var(--color-success);
  border-style: solid;
}
.release-pill--overdue {
  --_color: var(--color-danger);
}
.sprint-pill__label {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.calendar-month-nav {
  gap: 6px;
  align-items: center;
  flex-wrap: wrap;
  justify-content: flex-end;
  max-width: 100%;
  min-width: 0;
}
.filter-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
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

.calendar-day-dialog__header {
  padding: 12px;
  border-bottom: 1px solid var(--border);
}

.calendar-day-dialog__body {
  padding: 12px;
  overflow: auto;
}

.calendar-day-dialog__list {
  list-style: none;
  padding: 0;
  margin: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.calendar-day-dialog__item {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 8px;
  border-radius: var(--radius-md);
  cursor: pointer;
}

.calendar-day-dialog__inline {
  display: grid;
  grid-template-columns: auto 1fr;
  gap: 8px;
  align-items: baseline;
}

.calendar-day-dialog__item:hover {
  background: color-mix(in oklab, var(--surface) 82%, transparent);
}

.calendar-day-dialog__item:focus-visible {
  box-shadow: var(--focus-ring);
  outline: none;
}

.calendar-day-dialog__item .id {
  font-size: 11px;
  font-weight: 600;
  color: var(--color-muted);
  white-space: nowrap;
}

.calendar-day-dialog__item .title {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* Hover-revealed per-day add button */
.cell-add {
  list-style: none;
  opacity: 0;
  transition: opacity var(--duration-fast) var(--ease-standard);
}

.cell:hover .cell-add,
.cell-add:focus-within {
  opacity: 1;
}

.cell-add__btn {
  border: 1px dashed var(--color-border);
  background: transparent;
  border-radius: var(--radius-sm, 4px);
  color: var(--color-muted);
  font-size: var(--text-xs, 0.75rem);
  padding: 2px 6px;
  cursor: pointer;
  width: 100%;
  text-align: left;
}

.cell-add__btn:hover {
  color: var(--color-accent-strong);
  border-color: color-mix(in oklab, var(--color-accent) 50%, var(--color-border));
}

@media (hover: none) {
  .cell-add {
    opacity: 1;
  }
}

/* Month picker button + popover */
.month-picker {
  position: relative;
  display: inline-flex;
}
.month-picker__trigger {
  min-width: 170px;
  justify-content: center;
  font-weight: 600;
}
@media (max-width: 640px) {
  .month-picker__trigger {
    min-width: 132px;
  }
}
.month-picker__popover {
  position: absolute;
  top: calc(100% + 6px);
  left: 50%;
  transform: translateX(-50%);
  min-width: 240px;
  padding: 10px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: var(--radius-md);
  box-shadow: var(--shadow-popover);
  z-index: var(--z-popover);
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.month-picker__year-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
}
.month-picker__year {
  font-size: 0.95rem;
}
.month-picker__grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 4px;
}
.month-picker__month {
  appearance: none;
  background: transparent;
  border: 1px solid transparent;
  border-radius: var(--radius-base);
  padding: 6px 8px;
  font: inherit;
  color: inherit;
  cursor: pointer;
  text-align: center;
  transition:
    background 0.15s ease,
    border-color 0.15s ease;
}
.month-picker__month:hover {
  background: color-mix(in oklab, var(--fg) 8%, transparent);
}
.month-picker__month.current {
  border-color: color-mix(in oklab, var(--fg) 25%, transparent);
}
.month-picker__month.active {
  background: var(--color-accent);
  color: var(--color-accent-contrast);
  border-color: transparent;
}

/* Month slide transitions */
.calendar-slide-forward-enter-active,
.calendar-slide-forward-leave-active,
.calendar-slide-backward-enter-active,
.calendar-slide-backward-leave-active {
  transition:
    transform 0.28s ease,
    opacity 0.28s ease;
}
.calendar-slide-forward-enter-from {
  transform: translateX(24px);
  opacity: 0;
}
.calendar-slide-forward-leave-to {
  transform: translateX(-24px);
  opacity: 0;
}
.calendar-slide-backward-enter-from {
  transform: translateX(-24px);
  opacity: 0;
}
.calendar-slide-backward-leave-to {
  transform: translateX(24px);
  opacity: 0;
}
</style>
