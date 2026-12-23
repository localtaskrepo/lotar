<template>
  <div class="stat-row">
    <StatTile
      :label="`Throughput per ${bucketUnit}`"
      :value="fmt(throughputPerUnit, 1)"
      :delta="delta(throughputPerUnit, throughputPerUnitPrev, 'up', 1)"
    />
    <StatTile
      label="In progress"
      :value="fmt(wip.length)"
      caption="Started, not waiting, not done"
      :breakdown="statusParts(wip)"
    />
    <StatTile
      label="Waiting"
      :value="fmt(waiting.length)"
      :caption="waiting.length ? `Median wait ${formatDays(medianWait)}` : 'Blocked or waiting for an answer'"
      hint="Open tasks in a waiting status (Blocked, HelpNeeded); the wait runs from the last move into one"
      :breakdown="statusParts(waiting)"
      clickable
      @select="openWaiting"
    />
    <StatTile
      label="Cycle time (median)"
      :value="formatDays(cycleP50)"
      hint="From the first move into an active status to done"
      :delta="durationDelta(cycleP50, cycleP50Prev)"
    />
    <StatTile
      label="Cycle time (85th pct.)"
      :value="formatDays(cycleP85)"
      :caption="cycleP85 === null ? 'Needs 5 completed tasks' : ''"
      hint="85% of work finished within this time"
    />
    <StatTile label="Lead time (median)" :value="formatDays(leadP50)" hint="Creation to done" />
    <StatTile
      label="Flow efficiency"
      :value="flowEfficiency === null ? '—' : pct(flowEfficiency)"
      caption="Of lead time spent in active work"
      hint="Time the completed tasks spent in active statuses (not the starting one, waiting or done), over their lead time"
      :delta="flowEfficiencyDelta"
    />
  </div>
  <div class="chart-grid">
    <ChartCard
      class="span-2"
      title="Throughput"
      :subtitle="`Tasks completed per ${bucketUnit}`"
      :empty="!stats.completed"
    >
      <template #actions>
        <label class="toolbar-field">
          <span class="toolbar-field__label">Split by</span>
          <select v-model="throughputSplit" class="input toolbar-select" data-testid="insights-throughput-split">
            <option v-for="option in splitOptions" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </select>
        </label>
      </template>
      <ColumnChart
        :labels="bucketLabels"
        :series="throughputSeries"
        :partial="bucketPartial"
        :stacked="throughputSplit !== 'none'"
        :summary="`Completed tasks per ${bucketUnit}`"
      />
      <template #table>
        <SeriesTable :labels="bucketLabels" :series="throughputSeries" />
      </template>
    </ChartCard>
    <ChartCard
      title="Cycle time distribution"
      subtitle="Work completed in the period"
      :empty="!cycleMeasured"
      empty-text="No completed work with a recorded start."
    >
      <ColumnChart
        :labels="cycleBinLabels"
        :series="cycleBinSeries"
        summary="Number of completed tasks per cycle time range"
      />
      <template #table>
        <SeriesTable :labels="cycleBinLabels" :series="cycleBinSeries" />
      </template>
    </ChartCard>
    <ChartCard
      title="Time in status"
      subtitle="Average days, over the completed tasks that passed through each status"
      :empty="!statusTimes.length"
    >
      <BarList :rows="statusTimes" label="Average time in status" />
    </ChartCard>
    <ChartCard
      class="span-2"
      title="Aging work in progress"
      subtitle="Longest since work started; flagged when older than the 85th percentile cycle time"
      :empty="!wip.length"
      empty-text="Nothing is in progress."
    >
      <TaskTable :rows="agingRows" :columns="AGING_COLUMNS" @open="openTask" />
    </ChartCard>
    <ChartCard
      class="span-2"
      title="Longest waiting"
      subtitle="Blocked or waiting for an answer, longest first"
      :empty="!waiting.length"
      empty-text="Nothing is waiting."
    >
      <TaskTable :rows="waitingRows" :columns="WAITING_COLUMNS" :limit="10" @open="openTask" />
    </ChartCard>
  </div>
  <p class="insights-footnote muted">
    Sprint burndown, velocity and health live on the
    <RouterLink :to="{ path: '/sprints', query: project ? { project } : {} }">Sprints</RouterLink> page.
  </p>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import type { InsightsGroup } from '../../../api/types'
import { DURATION_BIN_LABELS, formatDays, unitsIn } from '../../../utils/insightsMetrics'
import BarList from '../BarList.vue'
import type { BarRow, StatDelta } from '../insightsTypes'
import ChartCard from '../ChartCard.vue'
import ColumnChart, { type ColumnSeries } from '../ColumnChart.vue'
import { fmt, median, pct, useInsights } from '../insightsContext'
import SeriesTable from '../SeriesTable.vue'
import StatTile from '../StatTile.vue'
import TaskTable, { type TaskTableRow } from '../TaskTable.vue'

const {
  data,
  project,
  range,
  prevRange,
  bucketLabels,
  bucketPartial,
  bucketUnit,
  stats,
  prevStats,
  series,
  wip,
  waiting,
  statusParts,
  openTasks,
  startedDays,
  waitedDays,
  delta,
  durationDelta,
  openTask,
} = useInsights()

// -- Speed -----------------------------------------------------------------------
const cycleP50 = computed(() => stats.value.cycle_p50)
const cycleP50Prev = computed(() => prevStats.value.cycle_p50)
const cycleP85 = computed(() => stats.value.cycle_p85)
const leadP50 = computed(() => stats.value.lead_p50)
const flowEfficiency = computed(() => stats.value.flow_efficiency)
/** Change in whole percentage points, as the tile shows them; none without both periods measured. */
const flowEfficiencyDelta = computed<StatDelta | null>(() => {
  const current = stats.value.flow_efficiency
  const previous = prevStats.value.flow_efficiency
  if (current == null || previous == null) return null
  const points = Math.round(current * 100) - Math.round(previous * 100)
  if (!points) return { text: 'No change', direction: 'flat', tone: 'neutral' }
  return {
    text: `${points > 0 ? 'Up' : 'Down'} ${Math.abs(points)} points from ${pct(previous)}`,
    direction: points > 0 ? 'up' : 'down',
    tone: points > 0 ? 'good' : 'bad',
  }
})
const cycleHistogram = computed(() => data.value?.cycle_histogram ?? [])
const cycleMeasured = computed(() => cycleHistogram.value.some((count) => count > 0))
const cycleBinLabels = DURATION_BIN_LABELS
const cycleBinSeries = computed(() => [{ label: 'Tasks', values: cycleHistogram.value }])
/** Per whole day/week/month in the range (partial buckets don't dilute it). */
const throughputPerUnit = computed(() => stats.value.completed / unitsIn(range.value, bucketUnit.value))
const throughputPerUnitPrev = computed(() =>
  prevRange.value ? prevStats.value.completed / unitsIn(prevRange.value, bucketUnit.value) : 0,
)

// -- Throughput split ("what did we spend capacity on?") ----------------------------
type SplitKey = 'none' | 'type' | 'priority' | 'closer' | 'assignee' | 'project'
const SPLIT_OPTIONS: Array<{ value: SplitKey; label: string }> = [
  { value: 'none', label: 'Nothing' },
  { value: 'type', label: 'Type' },
  { value: 'priority', label: 'Priority' },
  { value: 'closer', label: 'Completed by' },
  { value: 'assignee', label: 'Current assignee' },
  { value: 'project', label: 'Project' },
]
const throughputSplit = ref<SplitKey>('none')
const splitOptions = computed(() => SPLIT_OPTIONS.filter((option) => option.value !== 'project' || !project.value))
function splitGroups(key: Exclude<SplitKey, 'none'>): InsightsGroup[] {
  const by = data.value?.completed_by
  if (!by) return []
  return key === 'type' ? by.task_type : by[key]
}
const throughputSeries = computed<ColumnSeries[]>(() => {
  const key = throughputSplit.value
  if (key === 'none') return [{ label: 'Completed', values: series.value.completed }]
  // The four largest groups keep their own colour; the rest fold into Other.
  const groups = splitGroups(key)
  const top = groups.slice(0, groups.length > 4 ? 3 : 4)
  const blank = key === 'assignee' ? 'Unassigned' : key === 'closer' ? '(unknown)' : '(none)'
  const result: ColumnSeries[] = top.map((group) => ({ label: group.key || blank, values: group.series }))
  const rest = groups.slice(top.length)
  if (rest.length) {
    const values = bucketLabels.value.map((_, index) =>
      rest.reduce((sum, group) => sum + (group.series[index] ?? 0), 0),
    )
    result.push({ label: 'Other', muted: true, values })
  }
  return result
})

// -- Waiting (DEV-1467) ---------------------------------------------------------------
const medianWait = computed(() => median(waiting.value.map(waitedDays)))
const WAITING_COLUMNS = [
  { key: 'status', label: 'Status' },
  { key: 'assignee', label: 'Assignee' },
  { key: 'age', label: 'Waiting for', numeric: true },
]
const waitingRows = computed<TaskTableRow[]>(() =>
  waiting.value
    .map((task) => ({ task, age: waitedDays(task) }))
    .sort((a, b) => b.age - a.age)
    .map(({ task, age }) => ({
      id: task.id,
      title: task.title,
      cells: { status: task.status, assignee: task.assignee || '—', age: formatDays(age) },
    })),
)

/** The Tasks list with the waiting statuses among the open ones. */
function openWaiting() {
  const statuses = [...new Set(waiting.value.map((task) => task.status))]
  openTasks(statuses.length ? { status: statuses.join(',') } : {}, true)
}

// -- Where time goes -----------------------------------------------------------------
const statusTimes = computed<BarRow[]>(() =>
  (data.value?.time_in_status ?? []).map((entry) => ({
    key: entry.status,
    label: entry.status,
    value: entry.days,
    display: formatDays(entry.days),
    hint: `${pct(entry.share)} of completed tasks passed through ${entry.status}`,
    clickable: false,
  })),
)

const AGING_COLUMNS = [
  { key: 'status', label: 'Status' },
  { key: 'assignee', label: 'Assignee' },
  { key: 'age', label: 'In progress for', numeric: true },
]
const agingRows = computed<TaskTableRow[]>(() =>
  wip.value
    .map((task) => ({ task, age: startedDays(task) }))
    .sort((a, b) => b.age - a.age)
    .map(({ task, age }) => ({
      id: task.id,
      title: task.title,
      cells: { status: task.status, assignee: task.assignee || '—', age: formatDays(age) },
      alert: cycleP85.value !== null && age > cycleP85.value ? ['age'] : [],
    })),
)
</script>
