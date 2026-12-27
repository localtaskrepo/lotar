<template>
  <p v-if="!me" class="insights-callout">
    Your identity could not be resolved. Set a default reporter or a git user name to see your own work here.
  </p>
  <template v-else>
    <div class="stat-row">
      <StatTile
        label="Assigned to me"
        :value="fmt(myOpen.length)"
        caption="Open"
        :breakdown="statusParts(myOpen)"
        clickable
        @select="openTasks({ assignee: '@me' }, true)"
      />
      <StatTile label="In progress" :value="fmt(myWip.length)" :breakdown="statusParts(myWip)" />
      <StatTile
        label="Overdue"
        :value="fmt(myOverdue.length)"
        :tone="myOverdue.length ? 'alert' : 'neutral'"
        :breakdown="statusParts(myOverdue)"
        clickable
        @select="openTasks({ assignee: '@me', due: 'overdue' })"
      />
      <StatTile
        label="Due in the next 7 days"
        :value="fmt(myDueSoon.length)"
        caption="From today"
        :breakdown="statusParts(myDueSoon)"
      />
      <StatTile label="Completed" :value="fmt(myCompleted.length)" :caption="periodLabel" />
    </div>
    <div class="chart-grid">
      <ChartCard
        class="span-2"
        title="My open work"
        subtitle="Soonest deadline first, then priority"
        :empty="!myOpen.length"
        empty-text="Nothing assigned to you is open."
      >
        <TaskTable :rows="myOpenRows" :columns="MY_OPEN_COLUMNS" :limit="15" @open="openTask" />
      </ChartCard>
      <ChartCard
        class="span-2"
        title="Recently completed"
        :subtitle="periodLabel"
        :empty="!myCompleted.length"
        empty-text="Nothing completed in this period."
      >
        <TaskTable :rows="myCompletedRows" :columns="MY_COMPLETED_COLUMNS" @open="openTask" />
      </ChartCard>
    </div>
  </template>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { formatDays, parseDue } from '../../../utils/insightsMetrics'
import ChartCard from '../ChartCard.vue'
import { dayFormat, fmt, formatDue, useInsights } from '../insightsContext'
import StatTile from '../StatTile.vue'
import TaskTable, { type TaskTableRow } from '../TaskTable.vue'

const { me, priorities, periodLabel, open, completed, overdue, dueNext7Days, wip, statusParts, openTasks, openTask } =
  useInsights()

// Letter case aside, as the task list's `assignee:@me` (DEV-2158).
const isMine = (task: { assignee?: string }) => !!me.value && task.assignee?.toLowerCase() === me.value.toLowerCase()
const myOpen = computed(() => open.value.filter(isMine))
const myWip = computed(() => wip.value.filter(isMine))
const myOverdue = computed(() => overdue.value.filter(isMine))
const myDueSoon = computed(() => dueNext7Days.value.filter(isMine))
// The server lists completed work newest first.
const myCompleted = computed(() => completed.value.filter(isMine))

const priorityRank = computed(() => new Map(priorities.value.map((label, index) => [label.toLowerCase(), index])))
const MY_OPEN_COLUMNS = [
  { key: 'status', label: 'Status' },
  { key: 'priority', label: 'Priority' },
  { key: 'due', label: 'Due' },
]
const myOpenRows = computed<TaskTableRow[]>(() =>
  [...myOpen.value]
    .sort(
      (a, b) =>
        (parseDue(a.due_date) ?? Infinity) - (parseDue(b.due_date) ?? Infinity) ||
        (priorityRank.value.get(b.priority.toLowerCase()) ?? -1) -
          (priorityRank.value.get(a.priority.toLowerCase()) ?? -1),
    )
    .map((task) => ({
      id: task.id,
      title: task.title,
      cells: { status: task.status, priority: task.priority, due: formatDue(task.due_date) },
      alert: task.due_bucket === 'overdue' ? ['due'] : [],
    })),
)
const MY_COMPLETED_COLUMNS = [
  { key: 'done', label: 'Completed' },
  { key: 'cycle', label: 'Cycle time', numeric: true },
]
const myCompletedRows = computed<TaskTableRow[]>(() =>
  myCompleted.value.map((task) => ({
    id: task.id,
    title: task.title,
    cells: {
      done: dayFormat.format(task.done_at),
      cycle: formatDays(task.cycle_days),
    },
  })),
)
</script>
