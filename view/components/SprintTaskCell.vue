<template>
  <td :class="['task-cell', `task-cell--${col}`]">
    <span v-if="col === 'title'" class="task-title">
      <button type="button" class="task-open" :aria-label="openLabel" @click.stop="emit('open')">
        {{ taskTitle(task) }}
      </button>
      <FeatureSlot name="task-badge" :task-id="task.id" />
      <span
        v-if="multiSprint"
        class="task-title__badge badge badge--info"
        :title="multiSprintTooltip(task, contextSprintId)"
        :aria-label="multiSprintTooltip(task, contextSprintId)"
      >
        Multi
      </span>
    </span>
    <component
      :is="openLabel ? 'button' : 'span'"
      v-else
      :class="openLabel ? 'task-open' : 'task-value'"
      v-bind="openerAttrs"
    >
      <span :id="openLabel ? valueId : undefined" class="task-value">
        <template v-if="col === 'id'">
          <span class="task-cell__id">
            <span class="muted">{{ projectOf(task.id) }}</span>
            <strong>{{ numericOf(task.id) }}</strong>
          </span>
        </template>
        <template v-else-if="col === 'status'">
          <span class="status" :data-status="task.status">{{ task.status }}</span>
        </template>
        <template v-else-if="col === 'priority'">
          <span>{{ task.priority || '—' }}</span>
        </template>
        <template v-else-if="col === 'task_type'">
          <span>{{ task.task_type || '—' }}</span>
        </template>
        <template v-else-if="col === 'reporter'">
          <span v-if="task.reporter">{{ formatMember(task.reporter) }}</span>
          <span v-else class="muted">—</span>
        </template>
        <template v-else-if="col === 'assignee'">
          <span v-if="task.assignee">{{ formatMember(task.assignee) }}</span>
          <span v-else class="muted">—</span>
        </template>
        <template v-else-if="col === 'effort'">
          <span v-if="task.effort">{{ task.effort }}</span>
          <span v-else class="muted">—</span>
        </template>
        <template v-else-if="col === 'tags'">
          <span class="row" style="gap: 6px; flex-wrap: wrap; align-items: center">
            <span v-for="tag in task.tags" :key="task.id + '-tag-' + tag" class="tag" v-bind="tagAttrs(task.id, tag)">{{
              tag
            }}</span>
            <span v-if="!task.tags.length" class="muted">—</span>
          </span>
        </template>
        <template v-else-if="col === 'sprints'">
          <!-- Backlog rows have no sprint membership to show. -->
          <span v-if="contextSprintId === null" class="muted">—</span>
          <span v-else class="row" style="gap: 6px; flex-wrap: wrap; align-items: center">
            <span
              v-for="sprintId in task.sprints"
              :key="task.id + '-sprint-' + sprintId"
              class="chip small"
              :class="sprintStateClass(sprintId)"
            >
              {{ sprintLabel(sprintId) }}
            </span>
            <span v-if="!task.sprints.length" class="muted">—</span>
          </span>
        </template>
        <template v-else-if="col === 'due_date'">
          <span v-if="formatDue(task.due_date)" :class="{ 'text-overdue': overdue }">
            {{ formatDue(task.due_date) }}
          </span>
          <span v-else class="muted">—</span>
        </template>
        <template v-else-if="col === 'created'">
          <span :title="formatExact(task.created)">{{ formatRelative(task.created) }}</span>
        </template>
        <template v-else-if="col === 'modified'">
          <span :title="formatExact(task.modified)">{{ formatRelative(task.modified) }}</span>
        </template>
        <template v-else-if="col === 'attachments'">
          <span
            v-if="attachments.length"
            class="task-cell__attachments"
            :aria-label="`${attachments.length} attachments`"
          >
            <AttachmentTile v-for="item in attachments.slice(0, 3)" :key="item.path" :attachment="item" :size="24" />
            <span v-if="attachments.length > 3" class="muted">+{{ attachments.length - 3 }}</span>
          </span>
          <span v-else class="muted">—</span>
        </template>
        <template v-else>
          <span>{{ (task as any)[col] ?? '—' }}</span>
        </template>
      </span>
    </component>
  </td>
</template>

<script setup lang="ts">
import FeatureSlot from '../features/FeatureSlot'
import { tagAttrs } from '../composables/useTagColors'
import type { TaskDTO } from '../api/types'
import type { ColKey } from '../composables/useColumns'
import { formatRelativeTime, formatTaskDate } from '../utils/date'
import { formatMember } from '../utils/member'
import { numericOf, projectOf, taskTitle } from '../utils/text'
import { computed, useId } from 'vue'
import AttachmentTile from './AttachmentTile.vue'
import { taskAttachments } from '../utils/taskAttachments'

/**
 * One task cell shared by the sprint and backlog tables on the Sprints page.
 * `contextSprintId` is the sprint whose table renders the row, or `null` for
 * the backlog: it selects the multi-sprint tooltip wording and whether the
 * sprints column shows membership chips or a placeholder.
 */
const props = defineProps<{
  task: TaskDTO
  col: ColKey
  contextSprintId: number | null
  multiSprint: boolean
  overdue: boolean
  multiSprintTooltip: (task: TaskDTO, contextSprintId: number | null) => string
  sprintLabel: (id: number) => string
  sprintStateClass: (id: number) => string
  /** Set on the cell that opens the ticket: its button's name. */
  openLabel?: string
}>()

const emit = defineEmits<{ (e: 'open'): void }>()

const valueId = useId()

/** Outside the title column the name replaces the cell's value for screen readers, so the value describes the button. */
const openerAttrs = computed(() =>
  props.openLabel
    ? {
        type: 'button',
        'aria-label': props.openLabel,
        'aria-describedby': valueId,
        onClick: (event: MouseEvent) => {
          event.stopPropagation()
          emit('open')
        },
      }
    : {},
)

// Date-only due dates are local calendar days, like on every other page;
// `new Date('2026-11-05')` would parse UTC midnight and show the day before
// west of UTC.
const formatDue = (value?: string | null) => formatTaskDate(value)

const attachments = computed(() => (props.col === 'attachments' ? taskAttachments(props.task) : []))

const formatRelative = (value?: string | null) => formatRelativeTime(value, { empty: '—' })

function formatExact(value?: string | null) {
  if (!value) return ''
  try {
    return new Date(value).toLocaleString()
  } catch {
    return value || ''
  }
}
</script>

<style scoped>
.task-cell__attachments {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}

.task-value {
  display: contents;
}

.task-open {
  border: 0;
  background: transparent;
  padding: 0;
  font: inherit;
  color: inherit;
  text-align: left;
  cursor: pointer;
  overflow-wrap: anywhere;
}

.task-open:hover {
  text-decoration: underline;
}

.task-open:focus-visible {
  outline: 2px solid var(--color-accent);
  outline-offset: 2px;
  border-radius: var(--radius-sm, 0.25rem);
}

.task-title {
  font-weight: 600;
}

.task-title__badge {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  margin-left: 6px;
  cursor: default;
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

.status[data-status] {
  text-transform: capitalize;
}

.text-overdue {
  color: var(--color-danger-strong);
  font-weight: 600;
}
</style>
