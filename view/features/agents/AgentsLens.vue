<template>
  <p v-if="error" class="insights-callout" role="alert">Could not load the agent usage history: {{ error }}</p>
  <p v-else-if="loaded && !totals.jobs" class="insights-callout" role="status" data-testid="insights-agents-empty">
    No agent jobs ended in this period.
  </p>
  <div class="stat-row" data-testid="insights-agents-stats">
    <StatTile
      label="Cost"
      :value="cost(totals)"
      :caption="`List price · ${coverage(totals.priced_jobs)} priced`"
      hint="At today's list prices in the agent settings, from each job's tokens, for the jobs whose model has one"
    />
    <StatTile
      label="Reported cost"
      :value="reported(totals)"
      :caption="`${coverage(totals.reported_cost_jobs)} reported one`"
      hint="The cost the agent CLIs reported themselves (Claude Code does), not a list price"
    />
    <StatTile label="Jobs" :value="fmt(totals.jobs)" :caption="jobsCaption" />
    <StatTile
      label="Tokens in"
      :value="totals.metered_jobs ? compact(totals.input_tokens) : '—'"
      :caption="`${compact(totals.output_tokens)} out · ${coverage(totals.metered_jobs)} reported tokens`"
      hint="T3 Code jobs report no tokens; the sums cover the jobs that did"
    />
    <StatTile
      label="Cached input"
      :value="rate(totals.cached_input_tokens, totals.input_tokens)"
      hint="Share of input tokens read from the provider's prompt cache"
    />
    <StatTile
      label="Failed"
      :value="rate(totals.failed, totals.jobs)"
      :caption="jobCount(totals.failed)"
      :tone="totals.failed ? 'alert' : 'neutral'"
    />
    <StatTile
      label="Taken over"
      :value="rate(totals.takeovers, totals.jobs)"
      :caption="jobCount(totals.takeovers)"
      hint="Jobs that took over a T3 Code thread that ran again without a job"
    />
    <StatTile
      label="Stalled"
      :value="rate(totals.stalled, totals.jobs)"
      :caption="jobCount(totals.stalled)"
      hint="Jobs lotar marked stalled after no output for the stall timeout"
    />
    <StatTile
      label="Usage-limit pauses"
      :value="rate(totals.usage_limit_pauses, totals.jobs)"
      :caption="jobCount(totals.usage_limit_pauses)"
      hint="Jobs paused because the provider's usage limit was reached"
    />
    <StatTile
      label="Queued vs running"
      :value="`${hours(totals.queued_secs)} / ${hours(totals.running_secs)}`"
      hint="Time jobs waited in the queue, and time they ran"
    />
  </div>
  <div class="chart-grid">
    <ChartCard
      class="span-2"
      :title="METRICS[metric].title"
      :subtitle="`Per ${bucketUnit}, by when the job ended`"
      :empty="!totals.jobs"
    >
      <template #actions>
        <label class="toolbar-field">
          <span class="toolbar-field__label">Show</span>
          <select v-model="metric" class="input toolbar-select" data-testid="insights-agents-metric">
            <option v-for="(option, key) in METRICS" :key="key" :value="key">{{ option.label }}</option>
          </select>
        </label>
        <label class="toolbar-field">
          <span class="toolbar-field__label">Split by</span>
          <select v-model="split" class="input toolbar-select" data-testid="insights-agents-split">
            <option v-for="option in splitOptions" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </select>
        </label>
      </template>
      <ColumnChart
        :labels="bucketLabels"
        :series="usageSeries"
        :partial="bucketPartial"
        :stacked="split !== 'none'"
        :format="METRICS[metric].format"
        :integer="metric === 'jobs'"
        :summary="`${METRICS[metric].title} per ${bucketUnit}`"
      />
      <template #table>
        <SeriesTable :labels="bucketLabels" :series="usageSeries" />
      </template>
    </ChartCard>
    <ChartCard
      title="Cost by provider and model"
      subtitle="Jobs that ended in the period"
      :empty="!modelRows.length"
      data-testid="insights-agents-cost-by-model"
    >
      <TaskTable :rows="modelRows" :columns="COST_COLUMNS" :linked="false" row-label="Provider · model" />
    </ChartCard>
    <ChartCard
      title="Cost by round"
      subtitle="Jobs that ended in the period"
      :empty="!roundRows.length"
      data-testid="insights-agents-cost-by-round"
    >
      <TaskTable :rows="roundRows" :columns="COST_COLUMNS" :linked="false" row-label="Round" />
    </ChartCard>
    <ChartCard title="Outcomes" subtitle="Jobs that ended in the period" :empty="!totals.jobs">
      <BarList :rows="outcomeRows" label="Agent jobs by outcome" />
    </ChartCard>
    <ChartCard
      title="Review → fix rounds"
      subtitle="Tickets done in the period, by fix rounds"
      :empty="!doneTickets.length"
      empty-text="No ticket done in the period had agent jobs."
    >
      <BarList :rows="fixRoundRows" label="Done tickets by review to fix rounds" />
    </ChartCard>
    <ChartCard
      class="span-2"
      title="Cost per done ticket"
      data-testid="insights-agents-done-tickets"
      :subtitle="doneTicketSubtitle"
      :empty="!doneTickets.length"
      empty-text="No ticket done in the period had agent jobs."
    >
      <TaskTable :rows="doneTicketRows" :columns="DONE_TICKET_COLUMNS" @open="openTask" />
    </ChartCard>
  </div>
  <p class="insights-footnote muted">
    From lotar's own job records, all of a ticket's jobs for the cost per done ticket. The status and tag filters don't
    apply here.
  </p>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { api } from '../../api/client'
import type { AgentUsageDimension, AgentUsageReport, AgentUsageRow, AgentUsageTotals } from '../../api/agentTypes'
import type { ColumnSeries } from '../../components/insights/ColumnChart.vue'
import BarList from '../../components/insights/BarList.vue'
import ChartCard from '../../components/insights/ChartCard.vue'
import ColumnChart from '../../components/insights/ColumnChart.vue'
import { fmt, pct, useInsights } from '../../components/insights/insightsContext'
import type { BarRow } from '../../components/insights/insightsTypes'
import SeriesTable from '../../components/insights/SeriesTable.vue'
import StatTile from '../../components/insights/StatTile.vue'
import TaskTable, { type TaskTableRow } from '../../components/insights/TaskTable.vue'

const { project, range, buckets, bucketLabels, bucketPartial, bucketUnit, completed, openTask } = useInsights()

const EMPTY: AgentUsageTotals = {
  jobs: 0,
  completed: 0,
  failed: 0,
  cancelled: 0,
  paused: 0,
  usage_limit_pauses: 0,
  stalled: 0,
  takeovers: 0,
  review_jobs: 0,
  fix_jobs: 0,
  merge_jobs: 0,
  rework_jobs: 0,
  tickets: 0,
  agent_jobs: 0,
  metered_jobs: 0,
  input_tokens: 0,
  cached_input_tokens: 0,
  cache_write_tokens: 0,
  output_tokens: 0,
  turns: 0,
  cost_usd: 0,
  reported_cost_jobs: 0,
  list_price_cost_usd: 0,
  priced_jobs: 0,
  queued_secs: 0,
  running_secs: 0,
}

const moneyFormat = new Intl.NumberFormat(undefined, { style: 'currency', currency: 'USD' })
const compactFormat = new Intl.NumberFormat(undefined, { notation: 'compact', maximumFractionDigits: 1 })
const money = (value: number) => moneyFormat.format(value)
const compact = (value: number) => compactFormat.format(value)
const rate = (part: number, whole: number) => (whole ? pct(part / whole) : '—')
const jobCount = (count: number) => `${fmt(count)} ${count === 1 ? 'job' : 'jobs'}`
/** The list-price cost, or "—" when no job had a price. */
const cost = (row: AgentUsageTotals) => (row.priced_jobs ? money(row.list_price_cost_usd) : '—')
/** The cost the agents reported, or "—" when none did. */
const reported = (row: AgentUsageTotals) => (row.reported_cost_jobs ? money(row.cost_usd) : '—')
/** "12 of 40 agent jobs (30%)": the share of jobs where an agent ran that a sum covers. */
const coverage = (count: number) => {
  const whole = totals.value.agent_jobs
  return `${fmt(count)} of ${fmt(whole)} agent jobs${whole ? ` (${rate(count, whole)})` : ''}`
}
function hours(secs: number): string {
  if (secs < 3600) return `${fmt(secs / 60)}m`
  return secs < 48 * 3600 ? `${fmt(secs / 3600, 1)}h` : `${fmt(secs / 86400, 1)}d`
}

type MetricKey = 'cost' | 'tokens' | 'jobs'
const METRICS: Record<
  MetricKey,
  { label: string; title: string; value: (row: AgentUsageTotals) => number; format: (value: number) => string }
> = {
  cost: { label: 'Cost', title: 'Agent cost', value: (row) => row.list_price_cost_usd, format: money },
  tokens: {
    label: 'Tokens',
    title: 'Agent tokens',
    value: (row) => row.input_tokens + row.output_tokens,
    format: compact,
  },
  jobs: { label: 'Jobs', title: 'Agent jobs', value: (row) => row.jobs, format: (value) => fmt(value) },
}
const metric = ref<MetricKey>('cost')

type SplitKey =
  'none' | Extract<AgentUsageDimension, 'project' | 'profile' | 'provider' | 'model' | 'kind' | 'sprint' | 'release'>
const SPLIT_OPTIONS: Array<{ value: SplitKey; label: string }> = [
  { value: 'none', label: 'Nothing' },
  { value: 'project', label: 'Project' },
  { value: 'profile', label: 'Profile' },
  { value: 'provider', label: 'Provider' },
  { value: 'model', label: 'Model' },
  { value: 'kind', label: 'Round' },
  { value: 'sprint', label: 'Sprint' },
  { value: 'release', label: 'Release' },
]
const split = ref<SplitKey>('none')
const splitOptions = computed(() => SPLIT_OPTIONS.filter((option) => option.value !== 'project' || !project.value))
watch(project, (value) => {
  if (value && split.value === 'project') split.value = 'none'
})

// -- Loading ---------------------------------------------------------------------------------
const report = ref<AgentUsageReport | null>(null)
const modelReport = ref<AgentUsageReport | null>(null)
const roundReport = ref<AgentUsageReport | null>(null)
const ticketReport = ref<AgentUsageReport | null>(null)
const error = ref('')
const loaded = ref(false)
let generation = 0

async function load() {
  const current = ++generation
  const period = {
    project: project.value || undefined,
    since: new Date(range.value.start).toISOString(),
    until: new Date(range.value.end).toISOString(),
  }
  try {
    const [byDay, byModel, byRound, byTicket] = await Promise.all([
      api.agentUsage({ group: 'day', split: split.value === 'none' ? undefined : split.value, ...period }),
      api.agentUsage({ group: 'provider', split: 'model', ...period }),
      api.agentUsage({ group: 'kind', ...period }),
      // All of each ticket's jobs, whenever they ran: a ticket done this period may have started earlier. Keyed by
      // current ID and not limited to the project: a moved ticket's jobs under an earlier ID count (DEV-183).
      api.agentUsage({ group: 'ticket' }),
    ])
    if (current !== generation) return
    report.value = byDay
    modelReport.value = byModel
    roundReport.value = byRound
    ticketReport.value = byTicket
    error.value = ''
  } catch (err) {
    if (current !== generation) return
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    if (current === generation) loaded.value = true
  }
}
watch([project, () => range.value.start, () => range.value.end, split], load, { immediate: true })

const totals = computed(() => report.value?.totals ?? EMPTY)
const jobsCaption = computed(() => {
  const t = totals.value
  const idle = t.jobs - t.agent_jobs
  return `On ${fmt(t.tickets)} tickets${idle ? ` · ${jobCount(idle)} ran no agent` : ''}`
})

// -- Cost tables -----------------------------------------------------------------------------
const COST_COLUMNS = [
  { key: 'cost', label: 'List price', numeric: true },
  { key: 'reported', label: 'Reported', numeric: true },
  { key: 'jobs', label: 'Jobs', numeric: true },
  { key: 'tokens', label: 'Tokens', numeric: true },
]
const ROUND_LABELS: Record<string, string> = {
  fix: 'Fix',
  review: 'Review',
  merge: 'Merge',
  triage: 'Triage',
  other: 'Implement and other',
}
function costRow(id: string, title: string, row: AgentUsageRow, detail?: string): TaskTableRow {
  return {
    id,
    title,
    detail,
    cells: {
      cost: cost(row),
      reported: reported(row),
      jobs: fmt(row.jobs),
      tokens: row.metered_jobs ? compact(row.input_tokens + row.output_tokens) : '—',
    },
  }
}
/** Most expensive first: list price, then reported cost, then jobs. */
const byCost = (a: AgentUsageRow, b: AgentUsageRow) =>
  b.list_price_cost_usd - a.list_price_cost_usd || b.cost_usd - a.cost_usd || b.jobs - a.jobs
const modelRows = computed<TaskTableRow[]>(() =>
  [...(modelReport.value?.rows ?? [])]
    .sort(byCost)
    .map((row) => costRow(`${row.key}/${row.split ?? ''}`, row.split ?? '(none)', row, row.key)),
)
const roundRows = computed<TaskTableRow[]>(() =>
  [...(roundReport.value?.rows ?? [])]
    .sort(byCost)
    .map((row) => costRow(row.key, ROUND_LABELS[row.key] ?? row.key, row)),
)

// -- Over time ------------------------------------------------------------------------------
/** The bucket a UTC day key ("2026-12-09") falls in; noon UTC is that date in every zone within 12 hours. */
function bucketIndex(day: string): number {
  const at = Date.parse(`${day}T12:00:00Z`)
  const list = buckets.value
  const first = list[0]
  if (!first || Number.isNaN(at)) return -1
  const index = list.findIndex((bucket) => at >= bucket.start && at < bucket.end)
  if (index >= 0) return index
  return at < first.start ? 0 : list.length - 1
}

const usageSeries = computed<ColumnSeries[]>(() => {
  const rows = report.value?.rows ?? []
  const value = METRICS[metric.value].value
  const sum = (keep: (row: AgentUsageRow) => boolean) => {
    const values = buckets.value.map(() => 0)
    for (const row of rows) {
      const index = bucketIndex(row.key)
      if (index >= 0 && keep(row)) values[index] = (values[index] ?? 0) + value(row)
    }
    return values
  }
  if (split.value === 'none') return [{ label: METRICS[metric.value].label, values: sum(() => true) }]
  // The four largest groups keep their own colour; the rest fold into Other.
  const byGroup = new Map<string, number>()
  for (const row of rows) {
    const group = row.split ?? '(none)'
    byGroup.set(group, (byGroup.get(group) ?? 0) + value(row))
  }
  // Sprints and releases split by ID and show their names.
  const names = new Map(rows.map((row) => [row.split ?? '(none)', row.split_label ?? row.split ?? '(none)']))
  const ranked = [...byGroup.entries()].sort((a, b) => b[1] - a[1]).map(([group]) => group)
  const top = ranked.slice(0, ranked.length > 4 ? 3 : 4)
  const series: ColumnSeries[] = top.map((group) => ({
    label: names.get(group) ?? group,
    values: sum((row) => (row.split ?? '(none)') === group),
  }))
  if (ranked.length > top.length) {
    series.push({ label: 'Other', muted: true, values: sum((row) => !top.includes(row.split ?? '(none)')) })
  }
  return series
})

const outcomeRows = computed<BarRow[]>(() => {
  const t = totals.value
  return [
    { key: 'completed', label: 'Completed', value: t.completed },
    { key: 'failed', label: 'Failed', value: t.failed, alert: t.failed > 0 },
    { key: 'cancelled', label: 'Cancelled', value: t.cancelled, muted: true },
    { key: 'paused', label: 'Paused', value: t.paused },
  ].filter((row) => row.value > 0)
})

// -- Done tickets ----------------------------------------------------------------------------
const doneTickets = computed(() => {
  const byTicket = new Map((ticketReport.value?.rows ?? []).map((row) => [row.key, row]))
  return completed.value
    .map((task) => ({ task, usage: byTicket.get(task.id) }))
    .filter((entry): entry is { task: (typeof entry)['task']; usage: AgentUsageRow } => entry.usage !== undefined)
    .sort((a, b) => b.usage.list_price_cost_usd - a.usage.list_price_cost_usd)
})
const doneTicketSubtitle = computed(() => {
  const list = doneTickets.value
  if (!list.length) return ''
  const cost = list.reduce((sum, entry) => sum + entry.usage.list_price_cost_usd, 0)
  return `${money(cost / list.length)} on average over ${fmt(list.length)} tickets done in the period`
})
const DONE_TICKET_COLUMNS = [
  { key: 'cost', label: 'Cost', numeric: true },
  { key: 'jobs', label: 'Jobs', numeric: true },
  { key: 'fixes', label: 'Review → fix rounds', numeric: true },
]
const doneTicketRows = computed<TaskTableRow[]>(() =>
  doneTickets.value.map(({ task, usage }) => ({
    id: task.id,
    title: task.title,
    cells: {
      cost: cost(usage),
      jobs: fmt(usage.jobs),
      fixes: fmt(usage.rework_jobs),
    },
  })),
)
const fixRoundRows = computed<BarRow[]>(() => {
  const labels = ['None', '1 round', '2 rounds', '3 or more']
  return labels.map((label, index) => {
    const value = doneTickets.value.filter(
      ({ usage }) => Math.min(usage.rework_jobs, labels.length - 1) === index,
    ).length
    return { key: String(index), label, value, alert: index === labels.length - 1 && value > 0 }
  })
})
</script>
