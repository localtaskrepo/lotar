<template>
  <p v-if="!bugTypesPresent" class="insights-callout">
    No bug-type tasks match this view. The project's <code>issue.bug_types</code> setting lists the types that count as
    bugs; without it, only Bug does.
  </p>
  <div class="stat-row">
    <StatTile
      label="Open bugs"
      :value="fmt(openBugs.length)"
      :tone="openBugs.length ? 'alert' : 'neutral'"
      :breakdown="statusParts(openBugs)"
      :clickable="bugTypesPresent"
      @select="openTasks({ has: bugFilter }, true)"
    />
    <StatTile label="Reported" :value="fmt(bugsReported)" :delta="delta(bugsReported, bugsReportedPrev, 'down')" />
    <StatTile label="Fixed" :value="fmt(bugsFixed)" :delta="delta(bugsFixed, bugsFixedPrev, 'up')" />
    <StatTile label="Time to fix (median)" :value="formatDays(bugFixP50)" hint="Reported to done" />
    <StatTile label="Bug share" :value="bugShare === null ? '—' : pct(bugShare)" caption="Of new work in the period" />
    <StatTile
      label="Reopened"
      :value="fmt(reopened)"
      hint="Tasks of any type moved from done back to an open status in the period"
      :delta="delta(reopened, reopenedPrev, 'down')"
    />
    <StatTile
      label="Reopen rate"
      :value="reopenRate === null ? '—' : pct(reopenRate)"
      caption="Of tasks closed in the period"
      hint="Reopened tasks over the tasks closed in the period (completed or won't do)"
    />
  </div>
  <div class="chart-grid">
    <ChartCard
      class="span-2"
      title="Reported vs fixed"
      :subtitle="`Bugs per ${bucketUnit}`"
      :empty="!bugsReported && !bugsFixed"
    >
      <ColumnChart
        :labels="bucketLabels"
        :series="bugSeries"
        :partial="bucketPartial"
        :summary="`Bugs reported and fixed per ${bucketUnit}`"
      />
      <template #table>
        <SeriesTable :labels="bucketLabels" :series="bugSeries" />
      </template>
    </ChartCard>
    <ChartCard class="span-2" title="Open bugs over time" :empty="!bugTypesPresent">
      <TrendChart :labels="bucketLabels" :series="openBugTrend" summary="Open bugs over time" />
      <template #table>
        <SeriesTable :labels="bucketLabels" :series="openBugTrend" />
      </template>
    </ChartCard>
    <ChartCard title="Open bugs by priority" :empty="!openBugs.length">
      <BarList
        :rows="priorityRows(openBugs)"
        label="Open bugs by priority"
        clickable
        @select="(key) => openTasks({ has: bugFilter, priority: key }, true)"
      />
    </ChartCard>
    <ChartCard title="Oldest open bugs" :empty="!openBugs.length" empty-text="No open bugs.">
      <TaskTable :rows="oldestBugRows" :columns="OLDEST_BUG_COLUMNS" @open="openTask" />
    </ChartCard>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { DAY_MS, formatDays } from '../../../utils/insightsMetrics'
import BarList from '../BarList.vue'
import ChartCard from '../ChartCard.vue'
import ColumnChart from '../ColumnChart.vue'
import { fmt, pct, share, useInsights } from '../insightsContext'
import SeriesTable from '../SeriesTable.vue'
import StatTile from '../StatTile.vue'
import TaskTable, { type TaskTableRow } from '../TaskTable.vue'
import TrendChart from '../TrendChart.vue'

const {
  data,
  filter,
  now,
  bucketLabels,
  bucketPartial,
  bucketUnit,
  open,
  stats,
  prevStats,
  series,
  priorityRows,
  statusParts,
  delta,
  openTasks,
  openTask,
} = useInsights()

const bugTypes = computed(() => data.value?.bug_types ?? [])
const bugTypesPresent = computed(() => bugTypes.value.length > 0)
/** `has:bug` applies each project's own `issue.bug_types`, as the counts do (DEV-1891); the page's own `has` stays. */
const bugFilter = computed(() => [filter.value.has, 'bug'].filter(Boolean).join(','))
const openBugs = computed(() => open.value.filter((task) => task.bug))
const bugsReported = computed(() => stats.value.bugs_reported)
const bugsReportedPrev = computed(() => prevStats.value.bugs_reported)
const bugsFixed = computed(() => stats.value.bugs_fixed)
const bugsFixedPrev = computed(() => prevStats.value.bugs_fixed)
const bugFixP50 = computed(() => stats.value.bug_fix_p50)
const bugShare = computed(() => (stats.value.created ? bugsReported.value / stats.value.created : null))
const reopened = computed(() => stats.value.reopened)
const reopenedPrev = computed(() => prevStats.value.reopened)
const reopenRate = computed(() => share(reopened.value, stats.value.completed + stats.value.wont_do))

const bugSeries = computed(() => [
  { label: 'Reported', values: series.value.bugs_reported },
  { label: 'Fixed', values: series.value.bugs_fixed },
])
const openBugTrend = computed(() => [{ label: 'Open bugs', values: series.value.open_bugs }])

const OLDEST_BUG_COLUMNS = [
  { key: 'priority', label: 'Priority' },
  { key: 'assignee', label: 'Assignee' },
  { key: 'age', label: 'Age', numeric: true },
]
const oldestBugRows = computed<TaskTableRow[]>(() =>
  openBugs.value
    // An unknown creation time has no age: "—", listed last (DEV-1467).
    .map((task) => ({ task, age: task.created == null ? null : (now.value - task.created) / DAY_MS }))
    .sort((a, b) => (b.age ?? -1) - (a.age ?? -1))
    .map(({ task, age }) => ({
      id: task.id,
      title: task.title,
      cells: { priority: task.priority, assignee: task.assignee || '—', age: formatDays(age) },
    })),
)
</script>
