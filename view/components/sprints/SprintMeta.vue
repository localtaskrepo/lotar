<template>
  <div class="group-meta">
    <div class="meta-item">
      <span class="meta-label">ID</span>
      <span class="meta-value">#{{ recordId(sprint.id) }}</span>
    </div>
    <div v-if="projects" class="meta-item">
      <span class="meta-label">Project</span>
      <span class="meta-value">{{ projects }}</span>
    </div>
    <template v-if="sprint.actual_start">
      <div class="meta-item">
        <span class="meta-label">Started</span>
        <span class="meta-value" :title="formatRelative(sprint.actual_start)">
          {{ formatShortDate(sprint.actual_start) || formatRelative(sprint.actual_start) }}
        </span>
      </div>
    </template>
    <template v-else-if="sprint.planned_start">
      <div class="meta-item">
        <span class="meta-label">Planned start</span>
        <span class="meta-value" :title="formatRelative(sprint.planned_start)">
          {{ formatShortDate(sprint.planned_start) }}
        </span>
      </div>
    </template>
    <div
      v-if="startDelay"
      :class="['meta-item', startDelay.severity === 'danger' ? 'meta-item--danger' : 'meta-item--warning']"
    >
      <span class="meta-label">Start overdue</span>
      <span class="meta-value" :class="startDelay.severity === 'danger' ? 'meta-value--danger' : 'meta-value--warning'">
        {{ startDelay.elapsed }} late
        <span v-if="startDelay.limitLabel"> (limit {{ startDelay.limitLabel }}) </span>
      </span>
    </div>
    <template v-if="sprint.actual_end">
      <div class="meta-item">
        <span class="meta-label">Completed</span>
        <span class="meta-value" :title="formatRelative(sprint.actual_end)">
          {{ formatShortDate(sprint.actual_end) || formatRelative(sprint.actual_end) }}
        </span>
      </div>
    </template>
    <template v-else-if="sprint.planned_end">
      <div class="meta-item">
        <span class="meta-label">Planned end</span>
        <span class="meta-value" :title="formatRelative(sprint.planned_end)">
          {{ formatShortDate(sprint.planned_end) }}
        </span>
      </div>
    </template>
    <div v-if="sprint.plan_length" class="meta-item">
      <span class="meta-label">Length</span>
      <span class="meta-value">{{ sprint.plan_length }}</span>
    </div>
    <div v-if="capacitySummary(sprint)" class="meta-item">
      <span class="meta-label">Capacity</span>
      <span class="meta-value">
        <UiHoverButton
          v-if="tasks?.length"
          :label="`${sprint.display_name}: capacity ${capacitySummary(sprint)}, estimated effort`"
        >
          {{ capacitySummary(sprint) }}
          <template #card><UiBreakdown :rows="effortRows" /></template>
        </UiHoverButton>
        <template v-else>{{ capacitySummary(sprint) }}</template>
      </span>
    </div>
    <template v-for="meta in featureSprintMeta" :key="meta.id">
      <div v-if="meta.value(sprint.id)" class="meta-item" :data-testid="`sprint-${meta.id}`">
        <span class="meta-label">{{ meta.label }}</span>
        <span class="meta-value">{{ meta.value(sprint.id) }}</span>
      </div>
    </template>
    <div v-if="overdueLimit" class="meta-item">
      <span class="meta-label">Overdue</span>
      <span class="meta-value">{{ overdueLimit }}</span>
    </div>
    <template v-if="sprint.goal">
      <div
        class="meta-item meta-item--hover meta-item--truncate"
        :data-hover="sprint.goal"
        :title="sprint.goal"
        :aria-label="`Goal: ${sprint.goal}`"
        tabindex="0"
      >
        <span class="meta-label">Goal</span>
        <span class="meta-value meta-value--truncate">{{ sprint.goal }}</span>
      </div>
    </template>
    <template v-else-if="!sprint.planned_start && !sprint.actual_start && sprint.created">
      <div class="meta-item">
        <span class="meta-label">Created</span>
        <span class="meta-value">{{ formatRelative(sprint.created) }}</span>
      </div>
    </template>
    <div
      v-if="sprint.notes"
      class="meta-item meta-item--hover meta-item--notes"
      :data-hover="sprint.notes"
      :title="sprint.notes"
      :aria-label="`Notes: ${sprint.notes}`"
      tabindex="0"
    >
      <span class="meta-label">Notes</span>
      <span class="meta-value meta-value--icon" aria-hidden="true">
        <svg
          class="meta-icon"
          width="16"
          height="16"
          viewBox="0 0 16 16"
          xmlns="http://www.w3.org/2000/svg"
          focusable="false"
        >
          <path
            d="M3 1.5a.5.5 0 0 1 .5-.5h6.586a.5.5 0 0 1 .354.146l2.914 2.914a.5.5 0 0 1 .146.354V14.5a.5.5 0 0 1-.5.5H3.5a.5.5 0 0 1-.5-.5Z"
            fill="none"
            stroke="currentColor"
            stroke-width="1.1"
            stroke-linejoin="round"
          />
          <path
            d="M10 1.5V4a.5.5 0 0 0 .5.5H13"
            fill="none"
            stroke="currentColor"
            stroke-width="1.1"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
          <path
            d="M5 7.25h5.5M5 9.75h5.5M5 12.25h3.5"
            fill="none"
            stroke="currentColor"
            stroke-width="1.1"
            stroke-linecap="round"
          />
        </svg>
      </span>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { SprintListItem, TaskDTO } from '../../api/types'
import type { StartDelayInfo } from '../../composables/sprints/useSprintWindow'
import { useRecordProjects } from '../../composables/useRecordProjects'
import { featureSprintMeta } from '../../features/registry'
import type { BreakdownRow } from '../../utils/breakdown'
import { formatRelativeTime } from '../../utils/date'
import { effortTotals } from '../../utils/insightsMetrics'
import { recordId } from '../../utils/recordFolders'
import UiBreakdown from '../UiBreakdown.vue'
import UiHoverButton from '../UiHoverButton.vue'

const props = defineProps<{
  sprint: SprintListItem
  /** The sprint's tasks shown, for the effort next to its capacity. */
  tasks?: TaskDTO[]
  startDelay?: StartDelayInfo
  overdueLimit?: string
}>()

const { projectsLabel } = useRecordProjects()
const projects = computed(() => projectsLabel(props.sprint.id))

/** Estimates of the tasks shown against the capacity, per unit; a unit without a capacity shows its sum alone. */
const effortRows = computed<BreakdownRow[]>(() => {
  const tasks = props.tasks ?? []
  const totals = effortTotals(tasks)
  const round = (value: number) => Math.round(value * 10) / 10
  const units = [
    { unit: 'pts', sum: round(totals.points), capacity: props.sprint.capacity_points },
    { unit: 'h', sum: round(totals.hours), capacity: props.sprint.capacity_hours },
  ]
  const rows: BreakdownRow[] = []
  for (const { unit, sum, capacity } of units) {
    if (typeof capacity === 'number')
      rows.push({
        key: unit,
        label: 'Estimated',
        value: `${sum} of ${capacity} ${unit}`,
        part: 'effort',
        warn: sum > capacity,
      })
    else if (sum) rows.push({ key: unit, label: 'Estimated', value: `${sum} ${unit}`, part: 'effort' })
  }
  const missing = tasks.length - totals.estimated
  rows.push({ key: ':tasks', label: 'Tasks', value: tasks.length, part: 'tasks' })
  if (missing) rows.push({ key: ':missing', label: 'Without an estimate', value: missing, part: 'unestimated' })
  return rows
})

function capacitySummary(sprint: SprintListItem): string {
  const points = typeof sprint.capacity_points === 'number' ? sprint.capacity_points : null
  const hours = typeof sprint.capacity_hours === 'number' ? sprint.capacity_hours : null
  if (points === null && hours === null) {
    return ''
  }
  if (points !== null && hours !== null) {
    return `${points} pts / ${hours} h`
  }
  if (points !== null) {
    return `${points} pts`
  }
  return `${hours} h`
}

function formatShortDate(value?: string | null) {
  if (!value) return ''
  try {
    return new Date(value).toLocaleDateString(undefined, { dateStyle: 'medium' })
  } catch {
    return value || ''
  }
}

const formatRelative = (value?: string | null) => formatRelativeTime(value, { empty: '—' })
</script>

<style scoped>
.meta-item {
  display: inline-flex;
  align-items: baseline;
  gap: 6px;
  padding: 2px 0;
  font-size: var(--text-sm, 0.875rem);
  position: relative;
}

.meta-item--notes {
  align-items: center;
}

.meta-item--warning .meta-label {
  color: color-mix(in oklab, var(--color-warning) 55%, transparent);
}

.meta-item--danger .meta-label {
  color: color-mix(in oklab, var(--color-danger) 65%, transparent);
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
  line-height: 1.3;
}

.meta-item--hover {
  cursor: help;
  position: relative;
}

.meta-item--hover:focus-visible {
  outline: 2px solid color-mix(in oklab, var(--color-accent) 60%, transparent);
  outline-offset: 2px;
}

.meta-item--hover::after {
  content: attr(data-hover);
  position: absolute;
  left: 0;
  bottom: calc(100% + 12px);
  display: block;
  min-width: min(280px, 60vw);
  max-width: min(640px, 85vw);
  padding: 10px 12px;
  border-radius: var(--radius-popover);
  background: var(--surface);
  border: 1px solid color-mix(in oklab, var(--color-border) 90%, transparent);
  box-shadow: var(--shadow-popover);
  color: var(--color-fg, var(--fg));
  font-size: var(--text-sm, 0.875rem);
  line-height: 1.45;
  white-space: pre-line;
  overflow-wrap: anywhere;
  word-break: break-word;
  /* display:none keeps the tooltip out of layout when idle; an opacity-only
     hide would still inflate the page's scrollable width on narrow viewports. */
  display: none;
  z-index: var(--z-tooltip);
}

.meta-item--notes::after {
  min-width: min(360px, 70vw);
  max-width: min(720px, 85vw);
}

.meta-item--hover::before {
  content: '';
  position: absolute;
  left: 14px;
  bottom: calc(100% + 6px);
  width: 10px;
  height: 10px;
  background: var(--surface);
  border-left: 1px solid color-mix(in oklab, var(--color-border) 90%, transparent);
  border-top: 1px solid color-mix(in oklab, var(--color-border) 90%, transparent);
  transform: rotate(45deg);
  display: none;
  z-index: calc(var(--z-tooltip) - 1);
}

.meta-item--hover:hover::after,
.meta-item--hover:focus-visible::after {
  display: block;
}

.meta-item--hover:hover::before,
.meta-item--hover:focus-visible::before {
  display: block;
}

.meta-item--truncate {
  max-width: 100%;
  min-width: 0;
}

.meta-item--truncate .meta-value,
.meta-value--truncate {
  display: inline-block;
  min-width: 0;
  max-width: clamp(160px, 25vw, 240px);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  vertical-align: bottom;
}

.meta-value--icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 2px;
  color: var(--color-accent-strong);
}

.meta-value--warning {
  color: var(--color-warning);
}

.meta-value--danger {
  color: var(--color-danger);
}

.meta-icon {
  display: block;
}
</style>
