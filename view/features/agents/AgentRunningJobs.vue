<template>
  <AgentCard
    title="Running now"
    :note="loaded ? `${jobs.length}` : ''"
    what="the running jobs"
    :loaded="loaded"
    :loading="loading"
    :error="error"
    data-testid="agent-running"
    @retry="emit('retry')"
  >
    <p v-if="!jobs.length" class="running__empty">Nothing is running.</p>
    <ul v-else class="running__rows">
      <li v-for="job in jobs" :key="job.id">
        <button
          type="button"
          class="running-row"
          :class="{ 'running-row--selected': job.id === selectedId }"
          data-testid="agent-running-job"
          :data-job-id="job.id"
          @click="emit('select', job)"
        >
          <span class="running-row__id">{{ job.ticket_id }}</span>
          <span class="running-row__title">{{ titles[job.ticket_id]?.title }}</span>
          <span class="running-row__agent">{{ job.agent ? `@${job.agent}` : job.runner }}</span>
          <span class="running-row__num" :title="`Started ${formatDateTime(job.started_at || job.created_at)}`">{{
            jobDuration(job, now) || job.status
          }}</span>
          <span class="running-row__num running-row__cost">{{
            job.usage?.cost_usd === undefined ? '' : formatCost(job.usage.cost_usd)
          }}</span>
          <span v-if="job.question" class="running-row__last running-row__last--asks"
            >Asks: {{ job.question.title }}</span
          >
          <span v-else-if="job.last_message" class="running-row__last">{{ job.last_message.split('\n', 1)[0] }}</span>
        </button>
      </li>
    </ul>
  </AgentCard>
</template>

<script setup lang="ts">
import type { AgentJob } from '../../api/agentTypes'
import { formatDateTime } from '../../utils/date'
import AgentCard from './AgentCard.vue'
import { formatCost, jobDuration } from './agentJobs'

/** Every running job: the list grows with them and hides none (owner 2026-12-22). */
defineProps<{
  jobs: AgentJob[]
  titles: Record<string, { title: string }>
  now: number
  selectedId: string | null
  loaded: boolean
  loading: boolean
  error: string
}>()
const emit = defineEmits<{ retry: []; select: [job: AgentJob] }>()
</script>

<style scoped>
.running__empty {
  margin: 0;
  color: var(--color-muted);
}

.running__rows {
  margin: 0;
  padding: 0;
  list-style: none;
}

.running-row {
  display: grid;
  grid-template-columns: 76px minmax(0, 1fr) minmax(56px, max-content) 60px 44px;
  align-items: baseline;
  column-gap: 10px;
  width: 100%;
  padding: 4px 0;
  border: 0;
  border-top: 1px solid var(--color-border);
  background: none;
  color: var(--color-fg);
  font: inherit;
  text-align: left;
  cursor: pointer;
}

.running-row:hover {
  background: var(--color-surface);
}

.running-row:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
}

.running-row--selected {
  background: color-mix(in oklab, var(--color-accent) 12%, transparent);
}

.running-row__id {
  font-size: 12.5px;
  font-weight: 600;
  overflow-wrap: anywhere;
}

.running-row__title {
  overflow-wrap: anywhere;
}

.running-row__agent {
  font-size: 12px;
  color: var(--color-muted);
}

.running-row__num {
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  text-align: right;
  white-space: nowrap;
}

.running-row__cost {
  color: var(--color-muted);
}

.running-row__last {
  grid-column: 2;
  overflow: hidden;
  font-size: 12px;
  color: var(--color-muted);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.running-row__last--asks {
  font-weight: 600;
  color: var(--color-warning-strong);
}

/* A phone: ID, agent and duration on the first line, the title and the last message below. */
@container agents (max-width: 560px) {
  .running-row {
    grid-template-columns: max-content minmax(0, 1fr) max-content;
  }

  .running-row__title,
  .running-row__last {
    grid-column: 1 / -1;
  }

  .running-row__title {
    order: 1;
  }

  .running-row__last {
    order: 2;
  }

  .running-row__cost {
    display: none;
  }
}
</style>
