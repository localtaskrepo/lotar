<template>
  <fieldset
    v-if="report && report.totals.jobs"
    class="task-panel__group task-panel-agent-cost"
    data-testid="task-panel-agent-cost"
  >
    <legend>Agent cost</legend>
    <p class="task-panel-agent-cost__total">
      <strong data-testid="task-panel-agent-cost-total">{{
        report.totals.priced_jobs ? money(report.totals.list_price_cost_usd) : '—'
      }}</strong>
      <span class="muted">{{ jobsText(report) }}</span>
    </p>
    <ul v-if="report.rows.length > 1" class="task-panel-agent-cost__rounds" aria-label="Agent cost by round">
      <li v-for="row in report.rows" :key="row.key">
        <span>{{ ROUND_LABELS[row.key] ?? row.key }}</span>
        <span
          >{{ row.priced_jobs ? money(row.list_price_cost_usd) : 'not priced' }} · {{ row.jobs }}
          {{ row.jobs === 1 ? 'job' : 'jobs' }}</span
        >
      </li>
    </ul>
  </fieldset>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { api } from '../../api/client'
import type { AgentUsageReport } from '../../api/agentTypes'

const props = defineProps<{ taskId: string }>()

const ROUND_LABELS: Record<string, string> = {
  other: 'Implement and other',
  review: 'Review',
  fix: 'Fix',
  merge: 'Merge',
  triage: 'Triage',
}
const moneyFormat = new Intl.NumberFormat(undefined, { style: 'currency', currency: 'USD' })
const money = (value: number) => moneyFormat.format(value)

function jobsText({ totals }: AgentUsageReport): string {
  const jobs = `over ${totals.jobs} ${totals.jobs === 1 ? 'job' : 'jobs'}`
  return totals.priced_jobs < totals.jobs ? `${jobs}, ${totals.priced_jobs} priced` : jobs
}

const report = ref<AgentUsageReport | null>(null)
let generation = 0

watch(
  () => props.taskId,
  async (id) => {
    const current = ++generation
    report.value = null
    if (!id) return
    try {
      const result = await api.agentUsage({ ticket: id, group: 'kind' })
      if (current === generation) report.value = result
    } catch {
      // The cost is extra information: a panel without it is still complete.
      if (current === generation) report.value = null
    }
  },
  { immediate: true },
)
</script>

<style scoped>
.task-panel-agent-cost__total {
  margin: 0;
  display: flex;
  gap: var(--space-2, 0.5rem);
  align-items: baseline;
}

.task-panel-agent-cost__rounds {
  margin: var(--space-2, 0.5rem) 0 0;
  padding: 0;
  list-style: none;
  font-size: var(--text-sm, 0.875rem);
}

.task-panel-agent-cost__rounds li {
  display: flex;
  justify-content: space-between;
  gap: var(--space-3, 0.75rem);
}
</style>
