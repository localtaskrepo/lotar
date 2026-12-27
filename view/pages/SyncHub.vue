<template>
  <section class="sync-page">
    <PageHeader
      reload-label="Reload sync settings"
      :reloading="scopeLoading"
      :reload-disabled="false"
      @reload="handleReload"
    >
      <template #title>Sync</template>
      <template #subtitle>Review sync configuration and run manual syncs with status reporting.</template>
      <template #toolbar>
        <label class="toolbar-field" for="sync-scope">
          <span class="toolbar-field__label">Scope</span>
          <UiSelect id="sync-scope" v-model="project" class="toolbar-select">
            <option value="">Global</option>
            <option v-for="entry in projects" :key="entry.prefix" :value="entry.prefix">
              {{ formatProjectLabel(entry) }}
            </option>
          </UiSelect>
        </label>
      </template>
    </PageHeader>

    <p v-if="scopeLoadError" class="sync-error" data-testid="scope-load-error">{{ scopeLoadError }}</p>

    <div v-if="scopeLoading && !scopedInspect" class="sync-loading">
      <UiLoader>Loading sync settings…</UiLoader>
    </div>

    <div v-else class="sync-dashboard">
      <SyncRemotesCard
        :project="project"
        :config="config"
        :runner="runner"
        @add="remoteDialog.openAddRemoteDialog"
        @edit="remoteDialog.openEditRemoteDialog"
      />

      <SyncReportsCard :project="project" :reports="reports" :reports-dir-label="reportsDirLabel" />
    </div>
  </section>
  <SyncRemoteDialog :project="project" :dialog="remoteDialog" />
</template>

<script setup lang="ts">
import { computed, onUnmounted, watch } from 'vue'
import PageHeader from '../components/PageHeader.vue'
import SyncRemoteDialog from '../components/sync/SyncRemoteDialog.vue'
import SyncRemotesCard from '../components/sync/SyncRemotesCard.vue'
import SyncReportsCard from '../components/sync/SyncReportsCard.vue'
import UiLoader from '../components/UiLoader.vue'
import UiSelect from '../components/UiSelect.vue'
import { useSyncRemoteDialog } from '../composables/sync/useSyncRemoteDialog'
import { useSyncReports } from '../composables/sync/useSyncReports'
import { useSyncRunner } from '../composables/sync/useSyncRunner'
import { useSyncScopeConfig } from '../composables/sync/useSyncScopeConfig'
import { useConfigScope } from '../composables/useConfigScope'
import { useSyncRuns, type SyncScope } from '../composables/useSyncRuns'
import { formatProjectLabel } from '../utils/projectLabels'

const { projects, project } = useConfigScope()

const scope = computed<SyncScope>(() => project.value || '')

let alive = true

const config = useSyncScopeConfig(scope)
const { scopedInspect, scopeLoading, scopeLoadError, loadScopeConfig, reportsDirLabel } = config

const remoteDialog = useSyncRemoteDialog(scope, config)

const runs = useSyncRuns({
  onRunProgress: (run) => {
    runner.recordLiveEvent(run)
    reports.updateLiveSelectedFromRun(run)
  },
  onRunFinalized: (run) => {
    void reports.handleRunFinalized(run)
  },
  onExternalFinalized: () => {
    if (alive) void reports.loadReports()
  },
  onReconnect: () => {
    if (alive) void reports.loadReports()
  },
})

runs.connect()

const reports = useSyncReports(scope, config, runs)
const runner = useSyncRunner(scope, config, runs, reports)

watch(
  project,
  () => {
    // Invalidate in-flight report work from the previous scope before loading
    // the new one; selections never survive a scope switch.
    reports.resetReports()
    void loadScopeConfig(scope.value)
    void reports.loadReports()
  },
  { immediate: true },
)

onUnmounted(() => {
  alive = false
  runs.disconnect()
})

async function handleReload() {
  await loadScopeConfig()
}
</script>

<style scoped>
.sync-page {
  display: flex;
  flex-direction: column;
  gap: 16px;
  padding-bottom: 48px;
}

.sync-dashboard {
  display: grid;
  grid-template-columns: minmax(320px, 1fr) minmax(420px, 2fr);
  grid-template-areas: 'remotes reports';
  gap: 16px;
  align-items: start;
}

.sync-card {
  min-width: 0;
}

.sync-card--remotes {
  grid-area: remotes;
}

.sync-card--reports {
  grid-area: reports;
}

.sync-loading {
  padding: 16px 20px;
}

.sync-error {
  padding: 0 20px;
  color: var(--color-danger-strong);
}

@media (max-width: 1200px) {
  .sync-dashboard {
    grid-template-columns: 1fr;
    grid-template-areas:
      'remotes'
      'reports';
  }
}
</style>
