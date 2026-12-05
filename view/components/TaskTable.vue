<template>
  <div class="table-wrap" :class="{ 'task-table--compact': compactLayout }" ref="rootRef">
    <div
      v-if="showToolbar"
      class="table-toolbar row"
      style="justify-content: space-between; align-items: center; margin-bottom: 8px; position: relative"
    >
      <div class="row columns-control" style="gap: 8px; align-items: center; position: relative">
        <template v-if="props.showBulkControls">
          <div class="bulk-controls">
            <label class="bulk-controls__toggle columns-control__label">
              <input type="checkbox" :checked="bulk" @change="onToggleBulk($event)" />
              <span>Bulk select</span>
            </label>
            <span v-if="bulk" class="muted bulk-controls__count columns-control__selected"
              >Selected: {{ selected.length }} / {{ sorted.length }}</span
            >
            <div v-if="bulk" class="bulk-controls__menu" ref="bulkMenuPopover">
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
              <div v-if="showBulkMenu" class="menu-popover card bulk-actions-menu">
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
          </div>
        </template>
      </div>
      <div class="row controls" style="gap: 8px; align-items: center; flex-wrap: wrap">
        <ColumnsMenu
          :open="showColumnMenu"
          :options="fieldOptions"
          :is-visible="isVisible"
          :set-visible="toggleColumn"
          label="Table columns"
          @update:open="showColumnMenu = $event"
          @reset="resetColumns"
        >
          <template #trigger="{ open, toggle }">
            <UiButton
              class="columns-button"
              type="button"
              title="Configure columns"
              :aria-expanded="open"
              @click="toggle"
            >
              <IconGlyph name="columns" aria-hidden="true" />
              <span>Columns</span>
            </UiButton>
          </template>
        </ColumnsMenu>
        <UiButton class="add-button" type="button" aria-label="Add task" title="Add task" @click="$emit('add')">
          <IconGlyph name="plus" aria-hidden="true" />
          <span>Task</span>
        </UiButton>
      </div>
    </div>
    <!-- DEV-419: on a phone the header row is hidden, so sorting and select-all move here -->
    <div v-if="compactLayout && sortOptions.length" class="row task-table__sortbar" data-testid="task-table-sortbar">
      <input
        v-if="selectable"
        aria-label="Select all"
        type="checkbox"
        :checked="allSelected"
        @change="toggleAll($event)"
      />
      <label class="toolbar-field">
        <span class="toolbar-field__label">Sort by</span>
        <select
          class="input toolbar-select"
          :value="sort.key ?? ''"
          data-testid="task-table-sort"
          @change="onCompactSort(($event.target as HTMLSelectElement).value)"
        >
          <option v-if="!sort.key" value="" disabled>Choose a field</option>
          <option v-for="col in sortOptions" :key="col" :value="col">{{ headerLabel(col) }}</option>
        </select>
      </label>
      <UiButton
        icon-only
        type="button"
        :disabled="!sort.key"
        :aria-label="
          sort.dir === 'asc' ? 'Ascending order (click for descending)' : 'Descending order (click for ascending)'
        "
        :title="sort.dir === 'asc' ? 'Ascending' : 'Descending'"
        data-testid="task-table-sortdir"
        @click="onCompactSort(sort.key ?? '')"
      >
        <IconGlyph :name="sort.dir === 'asc' ? 'chevron-up' : 'chevron-down'" aria-hidden="true" />
      </UiButton>
    </div>
    <UiCard>
      <div class="table-scroll">
        <table class="table">
          <thead>
            <tr>
              <th v-if="selectable" style="width: 28px">
                <input
                  aria-label="Select all"
                  ref="selectAllRef"
                  type="checkbox"
                  :checked="allSelected"
                  @change="toggleAll($event)"
                />
              </th>
              <th
                v-for="col in visibleColumns"
                :key="col"
                :class="[{ sortable: isSortableCol(col), active: isSortableCol(col) && sort.key === col }]"
                :aria-sort="
                  isSortableCol(col)
                    ? sort.key === col
                      ? sort.dir === 'asc'
                        ? 'ascending'
                        : 'descending'
                      : 'none'
                    : undefined
                "
                :data-column="col"
                @dragover.prevent="onColDragOver(col, $event)"
                @drop.prevent="onColDrop(col, $event)"
              >
                <button
                  :class="[
                    'header-button',
                    {
                      'is-drag-over': dragOverCol === col,
                      'is-drag-over--after': dragOverCol === col && dragOverPos === 'after',
                      'is-dragging': draggingCol === col,
                    },
                  ]"
                  type="button"
                  draggable="true"
                  @click="onHeaderActivate(col)"
                  @keydown.enter.prevent="onSort(col)"
                  @keydown.space.prevent="onSort(col)"
                  @dragstart="onColDragStart(col, $event)"
                  @dragend="onColDragEnd"
                >
                  <span class="header-button__label">{{ headerLabel(col) }}</span>
                  <span v-if="isSortableCol(col)" class="header-button__sort" aria-hidden="true">
                    <template v-if="sort.key === col">
                      {{ sort.dir === 'asc' ? '▲' : '▼' }}
                    </template>
                    <template v-else> ⇅ </template>
                  </span>
                </button>
              </th>
              <th style="width: 1%; white-space: nowrap">Actions</th>
            </tr>
          </thead>
          <Transition name="task-rows" mode="out-in">
            <tbody :key="rowsKey">
              <tr
                v-for="t in sorted"
                :key="t.id"
                :class="{ 'is-recent': !!touchesMap[t.id] }"
                data-task-row
                tabindex="-1"
                @click="$emit('open', t.id)"
                @keydown.enter.self.prevent="$emit('open', t.id)"
              >
                <td v-if="selectable" class="task-table__select" @click.stop style="text-align: center">
                  <input type="checkbox" :checked="isSelected(t.id)" @change="toggleOne(t.id, $event)" />
                </td>
                <td
                  v-for="col in visibleColumns"
                  :key="col"
                  :class="[
                    'task-table__cell',
                    `task-table__cell--${col}`,
                    { 'task-table__cell--empty': isEmptyCell(t, col) },
                  ]"
                  :data-label="compactLabel(col)"
                >
                  <template v-if="col === 'id'">
                    <span class="muted">{{ projectOf(t.id) }}</span>
                    <strong style="margin-left: 6px">{{ numericOf(t.id) }}</strong>
                  </template>
                  <template v-else-if="col === 'title'">
                    <div class="task-table__title-wrapper">
                      <span
                        class="task-table__title-text"
                        :class="{ 'task-table__title-text--deleted': t.deleted_at != null }"
                        >{{ t.title }}</span
                      >
                      <ChildProgressCount :progress="t.child_progress" />
                      <AgentActivityIndicator :task-id="t.id" label class="task-table__agent" />
                      <OpenQuestion :task="t" class="task-table__question" />
                      <span
                        v-if="t.deleted_at != null"
                        class="tag task-table__deleted-badge"
                        :title="`Deleted ${fmtDateTime(t.deleted_at)}`"
                        data-testid="task-deleted-at"
                        >Deleted {{ relativeTime(t.deleted_at) }}</span
                      >
                      <span
                        v-if="t.archived"
                        class="tag task-table__deleted-badge"
                        title="In the project archive; read-only"
                        data-testid="task-archived"
                        >Archived</span
                      >
                      <div v-for="touch in asList(touchesMap[t.id])" :key="touch.kind" class="session-touch">
                        <span class="session-touch__badge" :class="touch.kind">{{ touchBadge(touch) }}</span>
                        <span>{{ relativeTime(touch.time) }}</span>
                        <span v-if="touch.actor">• {{ touch.actor }}</span>
                      </div>
                    </div>
                  </template>
                  <template v-else-if="col === 'status'">
                    <span
                      class="status"
                      :data-status="t.status"
                      :data-kind="statusKind(t.status, t.task_state?.is_done)"
                      ><span class="status-mark" aria-hidden="true"></span>{{ t.status }}</span
                    >
                  </template>
                  <template v-else-if="col === 'priority'">
                    <span>{{ t.priority }}</span>
                  </template>
                  <template v-else-if="col === 'task_type'">
                    <span>{{ t.task_type }}</span>
                  </template>
                  <template v-else-if="col === 'reporter'">
                    <span v-if="t.reporter">{{ formatMember(t.reporter) }}</span>
                    <span v-else class="muted">—</span>
                  </template>
                  <template v-else-if="col === 'assignee'">
                    <span v-if="t.assignee">{{ formatMember(t.assignee) }}</span>
                    <span v-else class="muted">—</span>
                  </template>
                  <template v-else-if="col === 'effort'">
                    <span v-if="(t as any).effort">{{ (t as any).effort }}</span>
                    <span v-else class="muted">—</span>
                  </template>
                  <template v-else-if="col === 'tags'">
                    <div class="row task-table__tags" :title="(t.tags || []).join(', ')">
                      <span v-for="tag in t.tags || []" :key="tag" class="tag" v-bind="tagAttrs(t.id, tag)">{{
                        tag
                      }}</span>
                    </div>
                  </template>
                  <template v-else-if="col === 'sprints'">
                    <div class="row" style="gap: 6px; flex-wrap: wrap; align-items: center">
                      <span
                        v-for="sprintId in t.sprints || []"
                        :key="`${t.id}-sprint-${sprintId}`"
                        class="chip small sprint-chip"
                        :class="sprintStateClass(sprintId)"
                        :title="sprintTooltip(sprintId)"
                      >
                        {{ sprintLabel(sprintId) }}
                      </span>
                      <span v-if="!(t.sprints && t.sprints.length)" class="muted">—</span>
                    </div>
                  </template>
                  <template v-else-if="col === 'releases'">
                    <div class="row" style="gap: 6px; flex-wrap: wrap; align-items: center">
                      <span
                        v-for="releaseId in t.releases || []"
                        :key="`${t.id}-release-${releaseId}`"
                        class="chip small release-chip"
                        :class="{ 'release-chip--released': releaseLookupLocal[releaseId]?.state === 'released' }"
                      >
                        {{ releaseLookupLocal[releaseId]?.label ?? `#${releaseId}` }}
                      </span>
                      <span v-if="!(t.releases && t.releases.length)" class="muted">—</span>
                    </div>
                  </template>
                  <template v-else-if="col === 'due_date'">
                    <span v-if="t.due_date" :class="{ overdue: isOverdue(t) }">{{ fmtDate(t.due_date) }}</span>
                    <span v-else class="muted">—</span>
                  </template>
                  <template v-else-if="col === 'modified'">
                    <span :title="fmtDateTime(t.modified)">{{ relativeTime(t.modified) }}</span>
                    <span v-if="touchesMap[t.id]?.actor" class="muted"> • {{ touchesMap[t.id]?.actor }}</span>
                  </template>
                  <template v-else-if="col === 'attachments'">
                    <span
                      v-if="taskAttachments(t).length"
                      class="task-table__attachments"
                      :title="
                        taskAttachments(t)
                          .map((a) => a.name)
                          .join('\n')
                      "
                    >
                      <AttachmentTile
                        v-for="attachment in taskAttachments(t).slice(0, 3)"
                        :key="attachment.path"
                        :attachment="attachment"
                        :size="28"
                        :title="attachment.name"
                      />
                      <span v-if="taskAttachments(t).length > 3" class="muted task-table__attachments-more"
                        >+{{ taskAttachments(t).length - 3 }}</span
                      >
                    </span>
                    <span v-else class="muted">—</span>
                  </template>
                  <template v-else-if="customFieldKey(col)">
                    <span>{{ customFieldText(t, col) }}</span>
                  </template>
                  <template v-else>
                    <span>{{ (t as any)[col] }}</span>
                  </template>
                </td>
                <td class="actions-cell" @click.stop>
                  <UiButton icon-only aria-label="Row actions" title="Actions" @click.stop="toggleRowMenu(t.id)">
                    <IconGlyph name="dots-horizontal" />
                  </UiButton>
                  <div v-if="isRowMenuOpen(t.id)" class="menu-popover card">
                    <template v-if="t.deleted_at != null">
                      <button
                        class="menu-item"
                        data-testid="task-row-restore"
                        @click="
                          () => {
                            $emit('restore', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="refresh" /></span>
                        <span class="menu-item__label">Restore…</span>
                      </button>
                      <button
                        class="menu-item danger"
                        data-testid="task-row-delete-forever"
                        @click="
                          () => {
                            $emit('delete-forever', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="trash" /></span>
                        <span class="menu-item__label">Delete permanently…</span>
                      </button>
                    </template>
                    <template v-else>
                      <button
                        class="menu-item"
                        @click="
                          () => {
                            $emit('edit-tags', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="tag" /></span>
                        <span class="menu-item__label">Edit tags</span>
                      </button>
                      <button
                        class="menu-item"
                        @click="
                          () => {
                            $emit('assign', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="user-add" /></span>
                        <span class="menu-item__label">Assign…</span>
                      </button>
                      <button
                        class="menu-item"
                        @click="
                          () => {
                            $emit('unassign', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="user-remove" /></span>
                        <span class="menu-item__label">Clear assignee</span>
                      </button>
                      <button
                        class="menu-item"
                        @click="
                          () => {
                            $emit('sprint-add', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag" /></span>
                        <span class="menu-item__label">Add to sprint…</span>
                      </button>
                      <button
                        class="menu-item"
                        @click="
                          () => {
                            $emit('sprint-remove', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag-remove" /></span>
                        <span class="menu-item__label">Remove from sprint…</span>
                      </button>
                      <button
                        class="menu-item"
                        :disabled="!hasReleases"
                        @click="
                          () => {
                            $emit('release-add', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag" /></span>
                        <span class="menu-item__label">Add to release…</span>
                      </button>
                      <button
                        class="menu-item danger"
                        @click="
                          () => {
                            $emit('delete', t.id)
                            closeRowMenu(t.id)
                          }
                        "
                      >
                        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="trash" /></span>
                        <span class="menu-item__label">Delete…</span>
                      </button>
                    </template>
                  </div>
                </td>
              </tr>
              <tr v-if="!loading && (!tasks || tasks.length === 0)" key="__empty__">
                <td :colspan="visibleColumns.length + (selectable ? 2 : 1)" class="muted">No tasks</td>
              </tr>
            </tbody>
          </Transition>
        </table>
      </div>
    </UiCard>
  </div>
</template>

<script setup lang="ts">
import { tagAttrs } from '../composables/useTagColors'
import AgentActivityIndicator from './AgentActivityIndicator.vue'
import ChildProgressCount from './ChildProgressCount.vue'
import OpenQuestion from './OpenQuestion.vue'
import AttachmentTile from './AttachmentTile.vue'
import type { TaskDTO } from '../api/types'
import { findCustomValue } from '../utils/customFields'
import { asList } from '../utils/lookup'
import { taskAttachments } from '../utils/taskAttachments'
import { computed, onMounted, onUnmounted, ref, watch, type ComponentPublicInstance } from 'vue'
import { useTaskTableState, type TaskTableEmit, type TaskTableProps } from '../composables/useTaskTableState'
import { useColumnDragReorder } from '../composables/useColumnDragReorder'
import { formatMember } from '../utils/member'
import ColumnsMenu from './ColumnsMenu.vue'
import IconGlyph from './IconGlyph.vue'
import UiButton from './UiButton.vue'
import UiCard from './UiCard.vue'
import { useCompactLayout } from '../composables/useCompactLayout'
import type { ColKey } from '../composables/useColumns'
import { statusKind } from '../utils/statusKind'

const props = withDefaults(defineProps<TaskTableProps & { showToolbar?: boolean }>(), {
  showBulkControls: true,
  showToolbar: true,
})
const emit = defineEmits<TaskTableEmit>()

const {
  columnOrder,
  fieldOptions,
  visibleColumns,
  headerLabel,
  customFieldKey,
  isVisible,
  showColumnMenu,
  toggleColumn,
  resetColumns,
  rootRef,
  sort,
  onSort,
  isSortableCol,
  toggleRowMenu,
  closeRowMenu,
  isRowMenuOpen,
  sorted,
  touchesMap,
  selected,
  allSelected,
  selectAllRef,
  isSelected,
  toggleOne,
  toggleAll,
  onToggleBulk,
  projectOf,
  numericOf,
  fmtDate,
  fmtDateTime,
  relativeTime,
  touchBadge,
  isOverdue,
} = useTaskTableState(props, emit)

// -- Compact phone rows (DEV-419) -------------------------------------------
const compactLayout = useCompactLayout()
const sortOptions = computed(() => visibleColumns.value.filter((col) => isSortableCol(col)))

/** A new field sorts ascending; the current one flips direction (the same rule as a header click). */
function onCompactSort(value: string) {
  const col = sortOptions.value.find((entry) => entry === value)
  if (col) onSort(col)
}

/** Rows hide empty fields instead of showing a dash. */
function isEmptyCell(task: TaskDTO, col: ColKey): boolean {
  if (col === 'reporter') return !task.reporter
  if (col === 'assignee') return !task.assignee
  if (col === 'priority') return !(task.priority || '').trim()
  if (col === 'task_type') return !(task.task_type || '').trim()
  if (col === 'effort') return !(task.effort || '').trim()
  if (col === 'tags') return !task.tags?.length
  if (col === 'sprints') return !task.sprints?.length
  if (col === 'releases') return !task.releases?.length
  if (col === 'due_date') return !task.due_date
  if (col === 'attachments') return !taskAttachments(task).length
  if (customFieldKey(col)) return customFieldText(task, col) === '—'
  return false
}

const COMPACT_LABELS: Record<string, string> = {
  reporter: 'Reporter',
  assignee: 'Assignee',
  task_type: 'Type',
  effort: 'Effort',
  due_date: 'Due',
  modified: 'Updated',
}

/** In rows, fields whose value alone is ambiguous get a short label. */
function compactLabel(col: ColKey): string | undefined {
  return COMPACT_LABELS[col] ?? (customFieldKey(col) ? headerLabel(col) : undefined)
}

const rowsKey = computed(() => sorted.value.map((t) => t.id).join('|'))

/** A custom field column's value for one task, or a dash when it is empty. */
function customFieldText(task: TaskDTO, col: string): unknown {
  const key = customFieldKey(col)
  return (key !== null && findCustomValue(task.custom_fields, key)) || '—'
}

const {
  draggingCol,
  dragOverCol,
  dragOverPos,
  onHeaderActivate,
  onColDragStart,
  onColDragOver,
  onColDrop,
  onColDragEnd,
} = useColumnDragReorder({
  mime: 'application/x-lotar-col',
  columnOrder,
  onSort,
})

const sprintLookup = computed(() => props.sprintLookup ?? {})
const releaseLookupLocal = computed(() => props.releaseLookup ?? {})
const hasReleases = computed(() => Object.keys(releaseLookupLocal.value).length > 0)
const hasSprintsLocal = computed(() => props.hasSprints ?? false)
const sprintsLoadingLocal = computed(() => props.sprintsLoading ?? false)

type BulkMenuButtonRef = HTMLElement | (ComponentPublicInstance & { $el: HTMLElement })

const showBulkMenu = ref(false)
const bulkMenuButton = ref<BulkMenuButtonRef | null>(null)
const bulkMenuPopover = ref<HTMLElement | null>(null)
const disableBulkActions = computed(() => !selected.value.length)
const disableSprintActions = computed(
  () => disableBulkActions.value || sprintsLoadingLocal.value || !hasSprintsLocal.value,
)

function sprintLabel(id: number) {
  const entry = sprintLookup.value[id]
  const raw = (entry?.label || `#${id}`).trim()
  const firstSpace = raw.indexOf(' ')
  if (firstSpace === -1) return raw
  const head = raw.slice(0, firstSpace)
  const tail = raw.slice(firstSpace + 1).trim()
  if (!tail) return head
  return `${head}\u00a0${tail}`
}

function sprintStateClass(id: number) {
  const state = sprintLookup.value[id]?.state?.toLowerCase()
  if (!state) return 'sprint--unknown'
  return `sprint--${state}`
}

function sprintTooltip(id: number) {
  return sprintLabel(id).replace(/\u00a0/g, ' ')
}

function toggleBulkMenu() {
  if (disableBulkActions.value) return
  showBulkMenu.value = !showBulkMenu.value
}

function closeBulkMenu() {
  showBulkMenu.value = false
}

type BulkMenuAction = 'assign' | 'unassign' | 'sprint-add' | 'sprint-remove' | 'delete'

function handleBulkAction(action: BulkMenuAction) {
  if (disableBulkActions.value) {
    closeBulkMenu()
    return
  }
  if ((action === 'sprint-add' || action === 'sprint-remove') && disableSprintActions.value) {
    closeBulkMenu()
    return
  }
  switch (action) {
    case 'assign':
      emit('bulk-assign')
      break
    case 'unassign':
      emit('bulk-unassign')
      break
    case 'sprint-add':
      emit('bulk-sprint-add')
      break
    case 'sprint-remove':
      emit('bulk-sprint-remove')
      break
    case 'delete':
      emit('bulk-delete')
      break
  }
  closeBulkMenu()
}

function handleOutsideClick(event: MouseEvent) {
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

function handleEscape(event: KeyboardEvent) {
  if (event.key === 'Escape') closeBulkMenu()
}

watch(selected, (value) => {
  if (!value.length) closeBulkMenu()
})

watch(
  () => props.bulk,
  (value) => {
    if (!value) closeBulkMenu()
  },
)

watch(sprintsLoadingLocal, (loadingNow) => {
  if (loadingNow) closeBulkMenu()
})

watch(hasSprintsLocal, (hasSprints) => {
  if (!hasSprints) closeBulkMenu()
})

watch(showBulkMenu, (open) => {
  if (open && disableBulkActions.value) {
    showBulkMenu.value = false
  }
})

onMounted(() => {
  if (typeof window !== 'undefined') {
    window.addEventListener('click', handleOutsideClick)
    window.addEventListener('keydown', handleEscape)
  }
})

onUnmounted(() => {
  if (typeof window !== 'undefined') {
    window.removeEventListener('click', handleOutsideClick)
    window.removeEventListener('keydown', handleEscape)
  }
})
</script>

<style scoped>
/* DEV-92: trash rows read as deleted at a glance. */
.task-table__title-text--deleted {
  text-decoration: line-through;
  color: var(--color-muted, inherit);
}

.task-table__deleted-badge {
  border: 1px solid color-mix(in oklab, var(--color-danger) 45%, transparent);
  color: var(--color-danger);
  background: color-mix(in oklab, var(--color-danger) 10%, transparent);
  white-space: nowrap;
}
</style>

<style scoped>
.table-wrap {
  width: 100%;
}
.table-scroll {
  width: 100%;
  overflow-x: auto;
}
.table-scroll::-webkit-scrollbar {
  height: 8px;
}
.table-scroll::-webkit-scrollbar-track {
  background: transparent;
}
.table-scroll::-webkit-scrollbar-thumb {
  background: color-mix(in oklab, var(--color-border) 70%, transparent);
  border-radius: var(--radius-pill);
}
.table {
  width: 100%;
  border-collapse: collapse;
  min-width: 720px;
}
th,
td {
  padding: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
  border-bottom: 1px solid var(--color-border, var(--border));
  vertical-align: middle;
}

thead th {
  text-align: left;
  font-weight: 600;
  color: var(--color-muted, var(--muted));
  user-select: none;
  cursor: default;
}

th.sortable {
  cursor: default;
}

th.active {
  color: var(--color-fg, var(--fg));
}

.header-button {
  display: flex;
  align-items: center;
  justify-content: flex-start;
  gap: var(--space-2, 0.5rem);
  width: 100%;
  background: transparent;
  border: none;
  padding: 0;
  font: inherit;
  color: inherit;
  cursor: pointer;
  white-space: nowrap;
}

.header-button.is-drag-over {
  outline: 1px dashed var(--color-border, var(--border));
  outline-offset: 2px;
  border-radius: var(--radius-sm, 0.25rem);
}

.header-button.is-drag-over.is-drag-over--after {
  outline-style: solid;
}

.header-button.is-dragging {
  opacity: 0.65;
}

.header-button:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
  border-radius: var(--radius-sm, 0.25rem);
}

.header-button__label {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}

.header-button__sort {
  font-size: 0.8rem;
  line-height: 1;
  min-width: 1.5em;
  text-align: center;
  color: var(--color-muted);
}

th.active .header-button__sort {
  color: var(--color-fg, var(--fg));
}

.task-table__cell {
  position: relative;
}

.task-table__cell--title {
  width: 38%;
  max-width: 480px;
  min-width: 200px;
}

@media (max-width: 1024px) {
  .task-table__cell--title {
    width: auto;
    max-width: none;
  }
}

.task-table__title-wrapper .task-table__agent {
  margin-left: 0;
}

.task-table__question {
  width: 100%;
  cursor: default;
}

.task-table__title-wrapper {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-1, 0.25rem);
  width: 100%;
  min-width: 0;
}

tbody tr {
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-standard);
}

tbody tr:focus-visible {
  outline: 2px solid var(--color-accent);
  outline-offset: -2px;
}

tbody tr:hover,
tbody tr:focus-within {
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 82%, transparent);
}

tbody tr.is-recent {
  background: color-mix(in oklab, var(--color-accent) 12%, transparent);
}

.status {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  color: var(--color-fg);
  font-weight: 500;
  white-space: nowrap;
}

/* DEV-1059: one line per task. Tags stay on the row's line and clip; the
   full list is in the cell's tooltip and the task panel. */
.task-table__tags {
  gap: 6px;
  flex-wrap: nowrap;
  align-items: center;
  max-width: 18rem;
  overflow: hidden;
}

.task-table__tags .tag {
  flex: none;
}

.task-table__cell--id {
  font-family: var(--font-mono);
  font-size: 0.8125rem;
  white-space: nowrap;
}

.task-table__cell--id strong {
  font-weight: 500;
}

.chip.small {
  font-size: var(--text-xs, 0.75rem);
  padding: calc(var(--space-1, 0.25rem)) var(--space-2, 0.5rem);
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 85%, transparent);
  border-radius: var(--radius-pill);
}

.chip.sprint-chip,
.chip.release-chip {
  max-width: 200px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.btn.icon-only {
  width: 36px;
  height: 36px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 0;
  font-size: 1.25rem;
}

.chip.sprint--active {
  background: color-mix(in oklab, var(--color-accent) 18%, transparent);
  color: var(--color-accent-strong);
}

.chip.sprint--overdue {
  background: color-mix(in oklab, var(--color-danger) 18%, transparent);
  color: var(--color-danger);
}

.chip.release-chip--released,
.chip.sprint--complete {
  background: color-mix(in oklab, var(--color-success) 18%, transparent);
  color: var(--color-success-strong);
}

.chip.sprint--pending,
.chip.sprint--unknown {
  background: color-mix(in oklab, var(--color-muted) 18%, transparent);
  color: var(--color-muted);
}

.columns-button {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  height: 2.25rem;
}

.table-toolbar {
  position: relative;
}

.table-toolbar .controls {
  margin-left: auto;
}

.overdue {
  color: var(--color-danger);
  font-weight: 600;
}

/* Row actions menu */
.actions-cell {
  position: relative;
  white-space: nowrap;
}

.menu-popover {
  position: absolute;
  top: calc(100% + var(--space-1, 0.25rem));
  right: 0;
  padding: var(--space-2, 0.5rem);
  border: 1px solid var(--color-border, var(--border));
  border-radius: var(--radius-md, 0.375rem);
  background: var(--color-bg, var(--bg));
  box-shadow: var(--shadow-popover);
  display: flex;
  flex-direction: column;
  gap: var(--space-1, 0.25rem);
  z-index: var(--z-popover);
}

.columns-control {
  align-items: center;
  min-height: 2.25rem;
}

.bulk-controls {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  min-height: 2.25rem;
}

.bulk-controls__toggle,
.bulk-controls__count {
  font-size: var(--text-sm, 0.875rem);
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 2.25rem;
  line-height: 2.25rem;
}

.bulk-controls__toggle input[type='checkbox'] {
  margin: 0;
}

.bulk-controls__menu {
  position: relative;
  display: inline-flex;
  align-items: center;
  height: 2.25rem;
}

.bulk-actions-menu {
  left: 0;
  right: auto;
  min-width: 220px;
}

.menu-item {
  background: transparent;
  border: none;
  text-align: left;
  padding: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
  border-radius: var(--radius-md, 0.375rem);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-standard);
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
}

.menu-item:hover {
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 75%, transparent);
}

.menu-item.danger {
  color: var(--color-danger);
}

.menu-item__icon {
  width: 1.75rem;
  height: 1.75rem;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  color: var(--color-muted);
  font-size: 1.15rem;
}

.menu-item.danger .menu-item__icon {
  color: inherit;
}

.menu-item__label {
  flex: 1;
}

.menu-separator {
  height: 1px;
  margin: var(--space-2, 0.5rem) 0;
  background: color-mix(in oklab, var(--color-border) 80%, transparent);
}

.task-table__title-text {
  display: block;
  width: 100%;
  font-weight: 500;
  color: var(--color-fg, var(--fg));
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.session-touch {
  display: inline-flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted);
  margin-top: 0;
  max-width: 100%;
}

.session-touch__badge {
  display: inline-flex;
  align-items: center;
  padding: 0 var(--space-1, 0.25rem);
  border-radius: var(--radius-pill);
  border: 1px solid color-mix(in oklab, var(--color-border) 90%, transparent);
  background: color-mix(in oklab, var(--color-surface) 85%, transparent);
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.session-touch__badge.created {
  border-color: color-mix(in oklab, var(--color-success) 40%, transparent);
  background: color-mix(in oklab, var(--color-success) 10%, transparent);
}

.session-touch__badge.updated {
  border-color: color-mix(in oklab, var(--color-accent) 40%, transparent);
  background: color-mix(in oklab, var(--color-accent) 12%, transparent);
}

.session-touch__badge.deleted {
  border-color: color-mix(in oklab, var(--color-danger) 40%, transparent);
  background: color-mix(in oklab, var(--color-danger) 12%, transparent);
}

.controls .add-button {
  font-weight: 600;
  height: 2.25rem;
  padding: 0 var(--space-4, 1rem);
  gap: var(--space-2, 0.5rem);
}

.controls .add-button .icon-glyph {
  font-size: 1rem;
}

.add-button:hover {
  background: var(--color-accent);
  color: var(--color-accent-contrast);
  border-color: transparent;
}

.add-button:hover .icon-glyph {
  color: inherit;
}

.task-table__attachments {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}

.task-table__attachments-more {
  font-size: 12px;
  margin-left: 2px;
}

/* -- Compact phone rows (DEV-419, DEV-1059): the title first, then ID,
   status, priority and actions, then the remaining fields. -- */
.task-table__sortbar {
  gap: var(--space-2, 0.5rem);
  margin-bottom: var(--space-2, 0.5rem);
  flex-wrap: wrap;
}

.task-table--compact .table-scroll {
  overflow: visible;
}

.task-table--compact .table,
.task-table--compact tbody {
  display: block;
  width: 100%;
  min-width: 0;
}

.task-table--compact thead {
  display: none;
}

.task-table--compact tbody tr {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px 10px;
  padding: 10px 0;
  border-bottom: 1px solid var(--color-border, var(--border));
}

.task-table--compact tbody tr:first-child {
  padding-top: 0;
}

.task-table--compact tbody tr:last-child {
  border-bottom: none;
}

.task-table--compact tbody td {
  order: 20;
  display: block;
  padding: 0;
  border: 0;
  width: auto;
  min-width: 0;
  max-width: 100%;
  font-size: var(--text-sm, 0.875rem);
}

.task-table--compact td.task-table__cell--empty {
  display: none;
}

.task-table--compact .task-table__select {
  order: 0;
}

.task-table--compact .task-table__cell--id {
  order: 2;
  white-space: nowrap;
}

.task-table--compact .task-table__cell--status {
  order: 3;
}

.task-table--compact .task-table__cell--priority {
  order: 4;
}

.task-table--compact .actions-cell {
  order: 5;
  margin-left: auto;
}

/* The ID line ends at the actions button; the other fields start a new line. */
.task-table--compact tbody tr::after {
  content: '';
  order: 6;
  flex-basis: 100%;
}

.task-table--compact .task-table__cell--title {
  order: 1;
  flex-basis: 100%;
  min-width: 0;
  font-size: var(--text-md, 1rem);
}

.task-table--compact .task-table__tags {
  max-width: 100%;
}

.task-table--compact .task-table__cell--title .task-table__title-text {
  white-space: normal;
  overflow-wrap: anywhere;
}

.task-table--compact td[data-label]::before {
  content: attr(data-label) ' ';
  color: var(--color-muted);
}
</style>
