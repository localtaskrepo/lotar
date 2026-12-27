<template>
  <div class="stat-row">
    <StatTile
      label="Open"
      :value="fmt(open.length)"
      caption="Right now"
      :breakdown="statusParts(open)"
      clickable
      @select="openTasks({}, true)"
    />
    <StatTile
      label="Completed"
      :value="fmt(stats.completed)"
      :delta="delta(stats.completed, prevStats.completed, 'up')"
      :breakdown="completedParts"
    />
    <StatTile
      label="Won't do"
      :value="fmt(stats.wont_do)"
      :caption="wontDoRate === null ? 'Not counted as completed' : `${pct(wontDoRate)} of closed tasks`"
      hint="Closed in the period in a done status that the project lists in issue.wont_do_states; not counted as completed. The rate is over the tasks closed in the period (completed or won't do)"
    />
    <StatTile label="Created" :value="fmt(stats.created)" :delta="delta(stats.created, prevStats.created, null)" />
    <StatTile
      label="Net flow"
      :value="signed(netFlow)"
      :caption="netFlow > 0 ? 'Open work grows' : netFlow < 0 ? 'Open work shrinks' : 'Open work holds'"
      hint="Created minus completed in the period; above 0 more came in than was completed"
    />
    <StatTile
      label="Median lead time"
      :value="formatDays(stats.lead_p50)"
      hint="Creation to done, for work completed in the period"
      :delta="durationDelta(stats.lead_p50, prevStats.lead_p50)"
    />
    <StatTile
      label="Overdue"
      :value="fmt(overdue.length)"
      :tone="overdue.length ? 'alert' : 'neutral'"
      caption="Right now"
      :breakdown="statusParts(overdue)"
      clickable
      @select="openTasks({ due: 'overdue' })"
    />
    <StatTile
      label="On time"
      :value="onTimeRate === null ? '—' : pct(onTimeRate)"
      :caption="onTimeCaption"
      hint="Completed tasks with a due date that finished by the end of their due day"
      :breakdown="onTimeParts"
    />
  </div>
  <div class="chart-grid">
    <ChartCard
      class="span-2"
      title="Created vs completed"
      :subtitle="`Per ${bucketUnit}, ${periodLabel.toLowerCase()}`"
      :empty="!stats.created && !stats.completed"
    >
      <ColumnChart
        :labels="bucketLabels"
        :series="flowSeries"
        :partial="bucketPartial"
        :summary="`Created and completed tasks per ${bucketUnit}`"
      />
      <template #table>
        <SeriesTable :labels="bucketLabels" :series="flowTable" />
      </template>
    </ChartCard>
    <ChartCard
      title="Open work over time"
      subtitle="Open tasks at the end of each period: is the backlog growing?"
      :empty="!total"
    >
      <TrendChart :labels="bucketLabels" :series="openTrendSeries" summary="Open tasks over time" />
      <template #table>
        <SeriesTable :labels="bucketLabels" :series="openTrendSeries" />
      </template>
    </ChartCard>
    <ChartCard
      title="Needs attention"
      subtitle="Open work that may be stuck or at risk"
      :empty="!attention.length"
      empty-text="Nothing needs attention."
    >
      <BarList :rows="attention" label="Needs attention" clickable @select="openAttention" />
    </ChartCard>
    <ChartCard class="span-2" title="Open work by" :subtitle="`${open.length} open tasks`" :empty="!open.length">
      <template #actions>
        <label class="toolbar-field">
          <span class="toolbar-field__label">Group</span>
          <select v-model="openDimension" class="input toolbar-select" data-testid="insights-open-dimension">
            <option v-for="option in OPEN_DIMENSIONS" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </select>
        </label>
      </template>
      <BarList
        :rows="openByDimension"
        :label="`Open tasks by ${openDimension}`"
        :limit="10"
        clickable
        @select="openDimensionRow"
      />
    </ChartCard>
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { formatDays } from '../../../utils/insightsMetrics'
import BarList from '../BarList.vue'
import { countRows } from '../../../utils/breakdown'
import type { BarRow } from '../insightsTypes'
import ChartCard from '../ChartCard.vue'
import ColumnChart from '../ColumnChart.vue'
import { entryRows, fmt, pct, share, useInsights } from '../insightsContext'
import SeriesTable from '../SeriesTable.vue'
import StatTile from '../StatTile.vue'
import TrendChart from '../TrendChart.vue'

const {
  data,
  types,
  priorities,
  periodLabel,
  bucketLabels,
  bucketPartial,
  bucketUnit,
  open,
  stats,
  prevStats,
  series,
  overdue,
  openByStatus,
  openByTag,
  priorityRows,
  statusParts,
  openRows,
  delta,
  durationDelta,
  openTasks,
} = useInsights()

const onTimeRate = computed(() => (stats.value.with_due ? stats.value.on_time / stats.value.with_due : null))
const onTimeCaption = computed(() =>
  stats.value.with_due ? `${stats.value.with_due} with a due date` : 'No completed work had a due date',
)
/** The tile's rate covers the first two; the third is the completed work it leaves out. */
const onTimeParts = computed(() =>
  countRows(
    [
      { key: 'on-time', label: 'On time', count: stats.value.on_time },
      { key: 'late', label: 'Late', count: stats.value.with_due - stats.value.on_time },
      { key: 'no-due', label: 'No due date', count: stats.value.completed - stats.value.with_due },
    ],
    stats.value.completed,
    'due',
  ),
)
const completedParts = computed(() =>
  entryRows(
    (data.value?.completed_by.task_type ?? []).map((group) => ({ key: group.key || '(none)', count: group.count })),
    stats.value.completed,
  ),
)

const flowSeries = computed(() => [
  { label: 'Created', values: series.value.created },
  { label: 'Completed', values: series.value.completed },
])
// Net flow (DEV-1467): created minus completed, per period and per bucket in the table.
const netFlow = computed(() => stats.value.created - stats.value.completed)
const signed = (value: number) => (value > 0 ? `+${fmt(value)}` : value < 0 ? `−${fmt(-value)}` : '0')
const flowTable = computed(() => [
  ...flowSeries.value,
  {
    label: 'Net flow',
    values: series.value.created.map((created, index) => created - (series.value.completed[index] ?? 0)),
  },
])
const wontDoRate = computed(() => share(stats.value.wont_do, stats.value.completed + stats.value.wont_do))
const openTrendSeries = computed(() => [{ label: 'Open', values: series.value.open }])
const total = computed(() => data.value?.total ?? 0)

// -- Needs attention -------------------------------------------------------------
const unassignedOpen = computed(() => open.value.filter((task) => !task.assignee))
const topPriority = computed(() => priorities.value[priorities.value.length - 1] ?? '')
const urgentUnassigned = computed(() =>
  unassignedOpen.value.filter((task) => topPriority.value && task.priority === topPriority.value),
)
const attention = computed<BarRow[]>(() =>
  [
    {
      key: 'overdue',
      label: 'Overdue',
      value: overdue.value.length,
      alert: true,
      breakdown: statusParts(overdue.value),
    },
    {
      key: 'urgent-unassigned',
      label: `${topPriority.value || 'Top priority'}, unassigned`,
      value: urgentUnassigned.value.length,
      alert: true,
      breakdown: statusParts(urgentUnassigned.value),
    },
    {
      key: 'stale',
      label: 'No update in 14 days',
      value: data.value?.stale_open ?? 0,
      // The Tasks list has no "not updated since" filter to drill into.
      clickable: false,
    },
    {
      key: 'unassigned',
      label: 'Unassigned',
      value: unassignedOpen.value.length,
      breakdown: statusParts(unassignedOpen.value),
    },
  ].filter((row) => row.value > 0),
)
function openAttention(key: string) {
  if (key === 'overdue') openTasks({ due: 'overdue' })
  else if (key === 'urgent-unassigned') openTasks({ assignee: '__none__', priority: topPriority.value }, true)
  else if (key === 'unassigned') openTasks({ assignee: '__none__' }, true)
}

// -- Open work by a chosen dimension -----------------------------------------------
type OpenDimension = 'status' | 'priority' | 'type' | 'assignee' | 'tag'
const OPEN_DIMENSIONS: Array<{ value: OpenDimension; label: string }> = [
  { value: 'status', label: 'Status' },
  { value: 'priority', label: 'Priority' },
  { value: 'type', label: 'Type' },
  { value: 'assignee', label: 'Assignee' },
  { value: 'tag', label: 'Tag' },
]
const DIMENSION_FILTER: Record<OpenDimension, string> = {
  status: 'status',
  priority: 'priority',
  type: 'type',
  assignee: 'assignee',
  tag: 'tags',
}
const openDimension = ref<OpenDimension>('status')
const openByDimension = computed<BarRow[]>(() => {
  switch (openDimension.value) {
    case 'priority':
      return priorityRows(open.value)
    case 'type':
      return openRows((task) => task.task_type, { order: types.value })
    case 'assignee':
      return openRows((task) => task.assignee, { blank: 'Unassigned' })
    case 'tag':
      return openByTag.value
    default:
      return openByStatus.value
  }
})
function openDimensionRow(key: string) {
  // `=ui` is the whole tag; `ui` would also open tickets tagged `guide` (DEV-2190).
  const value = openDimension.value === 'tag' ? `=${key}` : key
  openTasks({ [DIMENSION_FILTER[openDimension.value]]: value }, true)
}
</script>
