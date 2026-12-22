<template>
  <UiCard class="profiles-card" data-testid="agent-profiles" aria-label="Profiles">
    <div class="profiles-card__header">
      <h2 class="section-title">Profiles</h2>
      <span class="section-note">last {{ USAGE_DAYS }} days</span>
    </div>
    <div v-if="error" class="error">{{ error }}</div>
    <table class="profiles-table">
      <thead>
        <tr>
          <th scope="col">Profile</th>
          <th scope="col" class="num">Jobs</th>
          <th scope="col" class="num">Failed</th>
          <th scope="col" class="num">Cost</th>
          <th scope="col" aria-label="Run"></th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="row in shownRows" :key="row.name" data-testid="agent-profile-row" :data-profile="row.name">
          <th scope="row">
            <span class="profiles-table__name">@{{ row.name }}</span>
            <span v-if="row.settings" class="profiles-table__settings">{{ row.settings }}</span>
          </th>
          <td class="num">{{ row.jobs }}</td>
          <td class="num">{{ row.failedShare }}</td>
          <td class="num">{{ row.cost }}</td>
          <td class="profiles-table__run">
            <UiButton
              v-if="row.configured"
              variant="ghost"
              type="button"
              :aria-label="`Run @${row.name}`"
              @click="$emit('run', row.name)"
            >
              Run
            </UiButton>
          </td>
        </tr>
      </tbody>
    </table>
    <button
      v-if="rows.length > COLLAPSED_ROWS"
      type="button"
      class="link-button"
      data-testid="agent-profiles-toggle"
      @click="showAll = !showAll"
    >
      {{ showAll ? 'Show fewer' : `Show all ${rows.length}` }}
    </button>
  </UiCard>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api } from '../../api/client'
import type { AgentProfileInfo, AgentUsageRow } from '../../api/agentTypes'
import { formatCost, runSettings } from './agentJobs'
import { errorText } from '../../utils/errors'
import UiButton from '../../components/UiButton.vue'
import UiCard from '../../components/UiCard.vue'

// Each agent profile's jobs, failure share and cost of the last days, from the usage
// history (DEV-1327); it replaces the row of profile chips.
const props = defineProps<{ profiles: AgentProfileInfo[] }>()
defineEmits<{ run: [name: string] }>()

const USAGE_DAYS = 30
const COLLAPSED_ROWS = 4

const usage = ref<AgentUsageRow[]>([])
const error = ref('')
const showAll = ref(false)

onMounted(async () => {
  const since = new Date(Date.now() - USAGE_DAYS * 86_400_000).toISOString().slice(0, 10)
  try {
    usage.value = (await api.agentUsage({ group: 'profile', since })).rows
  } catch (err) {
    error.value = `Couldn't read the usage history: ${errorText(err)}`
  }
})

// The model ID, and the agent.models name and source it came from when the profile names one.
const modelLabel = (profile: AgentProfileInfo) =>
  profile.model && profile.model_name
    ? `${profile.model} (${profile.model_name} from ${profile.model_source})`
    : profile.model

// Every configured profile, and the profiles of the period's jobs that are no longer configured; most jobs first.
const rows = computed(() => {
  const byName = new Map(usage.value.filter((row) => row.key !== '(none)').map((row) => [row.key, row]))
  const names = [...new Set([...props.profiles.map((profile) => profile.name), ...byName.keys()])]
  return names
    .map((name) => {
      const profile = props.profiles.find((entry) => entry.name === name)
      const row = byName.get(name)
      const failed = row ? row.failed + row.cancelled : 0
      return {
        name,
        configured: !!profile,
        settings: profile
          ? [
              profile.runner,
              runSettings(modelLabel(profile), profile.effort),
              profile.permissions !== 'workspace' ? profile.permissions : '',
            ]
              .filter(Boolean)
              .join(' · ')
          : '',
        jobs: row?.jobs ?? 0,
        failedShare: row?.jobs ? `${Math.round((failed / row.jobs) * 100)}%` : '–',
        cost: row?.cost_usd ? formatCost(row.cost_usd) : '–',
      }
    })
    .sort((a, b) => b.jobs - a.jobs || a.name.localeCompare(b.name))
})

const shownRows = computed(() => (showAll.value ? rows.value : rows.value.slice(0, COLLAPSED_ROWS)))
</script>

<style scoped>
.profiles-card {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.profiles-card__header {
  display: flex;
  align-items: baseline;
  gap: 8px;
}

.section-title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.section-note {
  font-size: 13px;
  color: var(--color-muted);
}

.profiles-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}

.profiles-table th,
.profiles-table td {
  padding: 6px 8px;
  border-top: 1px solid var(--color-border);
  text-align: left;
  vertical-align: middle;
}

.profiles-table thead th {
  border-top: 0;
  font-size: 12px;
  font-weight: 600;
  color: var(--color-muted);
}

.profiles-table .num {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.profiles-table__name {
  font-weight: 600;
  color: var(--color-accent-strong);
}

.profiles-table__settings {
  margin-left: 8px;
  font-weight: 400;
  font-size: 12px;
  color: var(--color-muted);
  /* A long model ID or LOTAR_MODEL_<NAME> variable wraps; the Run column stays on screen. */
  overflow-wrap: anywhere;
}

.profiles-table__run {
  width: 1%;
  text-align: right;
}

.link-button {
  align-self: flex-start;
  padding: 0;
  border: none;
  background: none;
  color: var(--color-accent-strong);
  font-size: 12px;
  cursor: pointer;
}

@media (max-width: 640px) {
  .profiles-table__settings {
    display: block;
    margin-left: 0;
  }
}
</style>
