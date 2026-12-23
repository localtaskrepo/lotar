<template>
  <div class="stat-row">
    <StatTile
      label="People with open work"
      :value="fmt(assignees.length)"
      :caption="queuedOpen ? `${fmt(queuedOpen)} open on agents and queues` : 'Agents and queues not counted'"
    />
    <StatTile
      label="Unassigned"
      :value="fmt(unassignedOpen.length)"
      :tone="unassignedOpen.length ? 'alert' : 'neutral'"
      caption="Open tasks without an assignee"
      :breakdown="statusParts(unassignedOpen)"
      clickable
      @select="openTasks({ assignee: '__none__' }, true)"
    />
    <StatTile
      label="Active contributors"
      :value="fmt(contributors)"
      :caption="`People who made changes, ${periodLabel.toLowerCase()}`"
      hint="Agents and automation are not counted"
    />
    <StatTile label="Open per person" :value="fmt(openPerPerson, 1)" caption="Average across people with open work" />
  </div>
  <ChartCard
    title="Workload"
    subtitle="Open work per assignee, and the work each completed (made the move to done) in the period; agents, automation and queues listed after people"
    :empty="!people.length"
  >
    <div class="people-table">
      <table>
        <thead>
          <tr>
            <th
              v-for="column in PEOPLE_COLUMNS"
              :key="column.key"
              scope="col"
              :class="{ numeric: column.numeric }"
              :aria-sort="
                peopleSort.key === column.key ? (peopleSort.dir === 'asc' ? 'ascending' : 'descending') : 'none'
              "
            >
              <button type="button" class="sort-button" @click="sortPeople(column.key)">
                {{ column.label }}
                <span v-if="peopleSort.key === column.key" aria-hidden="true">{{
                  peopleSort.dir === 'asc' ? '▲' : '▼'
                }}</span>
              </button>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="person in people" :key="person.key">
            <td>
              <button type="button" class="link-button" @click="openTasks({ assignee: person.filter }, true)">
                {{ person.label }}
              </button>
              <span v-if="person.kind !== 'human'" class="kind-badge">{{ KIND_LABELS[person.kind] }}</span>
            </td>
            <td class="numeric">{{ person.open }}</td>
            <td class="numeric">{{ person.inProgress }}</td>
            <td class="numeric">{{ person.waiting }}</td>
            <td class="numeric" :class="{ alert: person.overdue > 0 }">{{ person.overdue }}</td>
            <td class="numeric">{{ person.completed }}</td>
            <td class="numeric">{{ formatDays(person.cycle) }}</td>
            <td
              class="numeric"
              :class="{ alert: cycleP85 !== null && person.oldest !== null && person.oldest > cycleP85 }"
            >
              {{ formatDays(person.oldest) }}
            </td>
            <td class="numeric">{{ person.effort }}</td>
          </tr>
        </tbody>
      </table>
    </div>
  </ChartCard>
  <div class="chart-grid">
    <ChartCard
      title="Completed per person"
      :subtitle="`Who made the move to done, ${periodLabel.toLowerCase()}`"
      :empty="!completedByPerson.length"
    >
      <BarList :rows="completedByPerson" label="Completed tasks per person" />
    </ChartCard>
    <ChartCard
      title="Completed by"
      subtitle="People, agents or automation, by who made the move to done"
      :empty="!completedByKind.length"
    >
      <BarList :rows="completedByKind" label="Completed tasks by kind of actor" />
    </ChartCard>
    <ChartCard title="Activity per person" subtitle="Status changes, edits and comments" :empty="!activity.length">
      <BarList :rows="activityRows" label="Changes per person" />
    </ChartCard>
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import type { InsightsActorKind, InsightsCompletedTask } from '../../../api/types'
import { countBy, effortTotals, formatDays } from '../../../utils/insightsMetrics'
import BarList from '../BarList.vue'
import ChartCard from '../ChartCard.vue'
import type { BarRow } from '../insightsTypes'
import { effortText, fmt, median, rows, useInsights, type OpenTask } from '../insightsContext'
import StatTile from '../StatTile.vue'

const { data, periodLabel, open, completed, overdue, stats, statusParts, startedDays, openTasks } = useInsights()
const cycleP85 = computed(() => stats.value.cycle_p85)

const unassignedOpen = computed(() => open.value.filter((task) => !task.assignee))

// DEV-1466: only people count as people; agents, automation and `@` queues are listed apart.
const KIND_LABELS: Record<InsightsActorKind, string> = {
  human: 'Person',
  agent: 'Agent',
  automation: 'Automation',
  queue: 'Queue',
}
const KIND_GROUPS: Record<InsightsActorKind, string> = {
  human: 'People',
  agent: 'Agents',
  automation: 'Automation',
  queue: 'Queues',
}
const kindOf = (name: string | null | undefined): InsightsActorKind =>
  (name && data.value?.actor_kinds?.[name.trim()]) || 'human'

interface PersonRow {
  key: string
  label: string
  filter: string
  kind: InsightsActorKind
  open: number
  inProgress: number
  waiting: number
  overdue: number
  completed: number
  cycle: number | null
  oldest: number | null
  effortHours: number
  effort: string
}
type PersonSort =
  'label' | 'open' | 'inProgress' | 'waiting' | 'overdue' | 'completed' | 'cycle' | 'oldest' | 'effortHours'
const PEOPLE_COLUMNS: Array<{ key: PersonSort; label: string; numeric: boolean }> = [
  { key: 'label', label: 'Person', numeric: false },
  { key: 'open', label: 'Open', numeric: true },
  { key: 'inProgress', label: 'In progress', numeric: true },
  { key: 'waiting', label: 'Waiting', numeric: true },
  { key: 'overdue', label: 'Overdue', numeric: true },
  { key: 'completed', label: 'Completed', numeric: true },
  { key: 'cycle', label: 'Cycle time', numeric: true },
  { key: 'oldest', label: 'Oldest in progress', numeric: true },
  { key: 'effortHours', label: 'Open effort', numeric: true },
]
const peopleSort = ref<{ key: PersonSort; dir: 'asc' | 'desc' }>({ key: 'open', dir: 'desc' })
function sortPeople(key: PersonSort) {
  const current = peopleSort.value
  peopleSort.value =
    current.key === key
      ? { key, dir: current.dir === 'asc' ? 'desc' : 'asc' }
      : { key, dir: key === 'label' ? 'asc' : 'desc' }
}

const people = computed<PersonRow[]>(() => {
  // One pass over open work (by assignee) and completed work (by who made the move to done; unknown ones left out).
  const groups = new Map<string, { open: OpenTask[]; done: InsightsCompletedTask[]; wip: OpenTask[] }>()
  const group = (key: string) => {
    let entry = groups.get(key)
    if (!entry) groups.set(key, (entry = { open: [], done: [], wip: [] }))
    return entry
  }
  for (const task of open.value) {
    const entry = group(task.assignee || '')
    entry.open.push(task)
    if (task.started_at != null) entry.wip.push(task)
  }
  for (const task of completed.value) if (task.closed_by) group(task.closed_by).done.push(task)
  const overdueIds = new Set(overdue.value.map((task) => task.id))
  const list = [...groups.entries()].map(([key, entry]) => ({
    key: key || '(unassigned)',
    label: key || 'Unassigned',
    filter: key || '__none__',
    kind: kindOf(key),
    open: entry.open.length,
    inProgress: entry.wip.length,
    waiting: entry.open.filter((task) => task.waiting).length,
    overdue: entry.open.filter((task) => overdueIds.has(task.id)).length,
    completed: entry.done.length,
    cycle: median(entry.done.map((task) => task.cycle_days)),
    oldest: entry.wip.length ? Math.max(...entry.wip.map(startedDays)) : null,
    effortHours: effortTotals(entry.open).hours,
    effort: effortText(entry.open),
  }))
  const { key, dir } = peopleSort.value
  const sign = dir === 'asc' ? 1 : -1
  return list.sort((a, b) => {
    // People first, then agents, automation and queues; Unassigned always last; missing values sort after real ones.
    const unassigned = Number(a.label === 'Unassigned') - Number(b.label === 'Unassigned')
    if (unassigned) return unassigned
    const people = Number(a.kind !== 'human') - Number(b.kind !== 'human')
    if (people) return people
    if (key === 'label') return sign * a.label.localeCompare(b.label)
    const left = a[key] ?? -Infinity
    const right = b[key] ?? -Infinity
    return sign * ((left as number) - (right as number)) || a.label.localeCompare(b.label)
  })
})
const assignees = computed(() =>
  people.value.filter((person) => person.kind === 'human' && person.label !== 'Unassigned' && person.open > 0),
)
const queuedOpen = computed(() =>
  people.value.filter((person) => person.kind !== 'human').reduce((sum, person) => sum + person.open, 0),
)
/** Rows of actors, non-people muted and named by kind. */
function actorRows(list: BarRow[]): BarRow[] {
  return list.map((row) => {
    const kind = kindOf(row.key)
    return kind === 'human' ? row : { ...row, muted: true, hint: KIND_LABELS[kind] }
  })
}
const openPerPerson = computed(() =>
  assignees.value.length ? assignees.value.reduce((sum, person) => sum + person.open, 0) / assignees.value.length : 0,
)
const completedByPerson = computed(() =>
  actorRows(
    rows(
      countBy(completed.value, (task) => task.closed_by, '(unknown)'),
      '(unknown)',
      // The Tasks list cannot filter by completion date.
      false,
    ),
  ),
)
const completedByKind = computed(() =>
  rows(
    countBy(completed.value, (task) => (task.closed_by ? KIND_GROUPS[kindOf(task.closed_by)] : null), '(unknown)'),
    '(unknown)',
    false,
  ),
)
const activity = computed(() =>
  (data.value?.activity ?? []).map((entry) => ({ key: entry.key || '(unknown)', count: entry.count })),
)
const activityRows = computed(() => actorRows(rows(activity.value, '(unknown)', false)))
const contributors = computed(
  () => activity.value.filter((entry) => entry.key !== '(unknown)' && kindOf(entry.key) === 'human').length,
)
</script>

<style scoped>
.people-table {
  overflow-x: auto;
}

.people-table table {
  width: 100%;
  border-collapse: collapse;
  font-size: var(--text-sm, 0.875rem);
}

.people-table th,
.people-table td {
  padding: var(--space-1, 0.25rem) var(--space-2, 0.5rem);
  border-bottom: 1px solid color-mix(in oklab, var(--color-border) 60%, transparent);
  text-align: left;
  white-space: nowrap;
}

.people-table thead th {
  font-weight: 500;
  color: var(--color-muted);
}

.people-table .numeric {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.people-table td.alert {
  color: var(--color-danger-strong);
  font-weight: 600;
}

.sort-button,
.link-button {
  padding: 0;
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  cursor: pointer;
}

.sort-button {
  font-weight: 500;
  white-space: nowrap;
}

.link-button {
  text-align: left;
}

.kind-badge {
  margin-left: var(--space-1, 0.25rem);
  padding: 0 var(--space-1, 0.25rem);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm, 4px);
  color: var(--color-muted);
  font-size: var(--text-xs, 0.75rem);
}

.link-button:hover {
  text-decoration: underline;
}

.sort-button:focus-visible,
.link-button:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
}
</style>
