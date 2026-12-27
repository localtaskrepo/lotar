<template>
  <UiCard class="sync-card sync-card--remotes">
    <div class="card-header">
      <div>
        <h3>Remotes & actions</h3>
      </div>
      <div class="card-actions">
        <UiButton type="button" variant="primary" :disabled="!scopeValid" @click="emit('add')">Add remote</UiButton>
        <label class="option-row option-row--inline">
          <input v-model="writeReport" type="checkbox" />
          <span>Write report to disk</span>
          <span class="muted option-row__hint">{{ reportsDirLabel }}</span>
        </label>
      </div>
    </div>

    <div class="card-body">
      <p v-if="!scopeValid" class="muted" data-testid="scope-unavailable">{{ scopeUnavailableHint }}</p>
      <p v-else-if="!remoteEntries.length" class="muted" data-testid="sync-no-remotes">
        No remotes configured for this scope.
      </p>
      <div v-else class="remote-stack">
        <div v-for="entry in remoteEntries" :key="entry.name" class="remote-row">
          <div class="remote-main">
            <div class="remote-title">
              <strong>{{ entry.name }}</strong>
              <span
                v-if="project && entry.origin === 'global'"
                class="pill pill--muted remote-origin-chip"
                title="Defined in the Global config; inherited by this project"
                >inherited</span
              >
              <span class="remote-provider">
                <IconGlyph :name="remoteProviderIcon(entry.remote)" />
                <span>{{ remoteProviderLabel(entry.remote) }}</span>
              </span>
              <span
                v-if="runStatus(entry.name)"
                :class="['pill', runStatusClass(entry.name), 'pill--interactive']"
                role="button"
                tabindex="0"
                :aria-label="`${runStatusLabel(entry.name)}: last run of ${entry.name}`"
                @click.stop="openLatestTaskByRemote(entry.name)"
                @keydown.enter.prevent="openLatestTaskByRemote(entry.name)"
                @keydown.space.prevent="openLatestTaskByRemote(entry.name)"
              >
                {{ runStatusLabel(entry.name) }}
              </span>
            </div>
            <div v-if="hasValue(entry.remote.auth_profile) || hasValue(entry.remote.filter)" class="remote-meta">
              <span v-if="hasValue(entry.remote.auth_profile)" class="remote-meta__item">
                <span class="remote-meta__label muted">Auth</span>
                <span class="remote-meta__value">{{ entry.remote.auth_profile }}</span>
              </span>
              <span v-if="hasValue(entry.remote.filter)" class="remote-meta__item">
                <span class="remote-meta__label muted">Filter</span>
                <span class="remote-meta__value">{{ entry.remote.filter }}</span>
              </span>
            </div>
          </div>
          <div class="remote-actions">
            <UiButton
              class="remote-action"
              type="button"
              :aria-label="`Pull ${entry.name}`"
              :disabled="isRemoteNameBusy(entry.name)"
              @click="runSync('pull', entry)"
              >Pull</UiButton
            >
            <UiButton
              class="remote-action"
              type="button"
              :aria-label="`Push ${entry.name}`"
              :disabled="isRemoteNameBusy(entry.name)"
              @click="runSync('push', entry)"
              >Push</UiButton
            >
            <UiButton
              class="remote-action"
              type="button"
              :aria-label="`Check ${entry.name}`"
              :disabled="isRemoteNameBusy(entry.name)"
              @click="runSync('check', entry)"
              >Check</UiButton
            >
            <UiButton
              class="remote-action"
              type="button"
              :aria-label="`Edit ${entry.name}`"
              :disabled="isRemoteNameBusy(entry.name)"
              @click="emit('edit', entry)"
              >Edit</UiButton
            >
          </div>
        </div>
      </div>
    </div>
  </UiCard>
</template>

<script setup lang="ts">
import type { SyncRunnerState } from '../../composables/sync/useSyncRunner'
import type { SyncRemoteEntry, SyncScopeConfig } from '../../composables/sync/useSyncScopeConfig'
import type { SyncRun } from '../../composables/useSyncRuns'
import { hasValue, remoteProviderIcon, remoteProviderLabel } from '../../utils/syncRemotes'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiCard from '../UiCard.vue'

/** The remotes of the current scope with their pull, push, check and edit actions. */
const props = defineProps<{
  project: string
  config: SyncScopeConfig
  runner: SyncRunnerState
}>()

const emit = defineEmits<{
  (e: 'add'): void
  (e: 'edit', entry: SyncRemoteEntry): void
}>()

const { scopeValid, scopeUnavailableHint, remoteEntries, reportsDirLabel } = props.config
const { writeReport, lastRunByRemote, isRemoteNameBusy, openLatestTaskByRemote, runSync } = props.runner

function runStatus(name: string): SyncRun['status'] | null {
  return lastRunByRemote.value[name]?.status ?? null
}

function runStatusLabel(name: string): string {
  const status = runStatus(name)
  return status ? statusLabel(status) : ''
}

function runStatusClass(name: string): string {
  const status = runStatus(name)
  return status ? statusClass(status) : 'pill--muted'
}

function statusLabel(status: SyncRun['status']): string {
  if (status === 'running') return 'Running'
  if (status === 'error') return 'Failed'
  if (status === 'success') return 'Success'
  return 'Unknown'
}

function statusClass(status: SyncRun['status']): string {
  if (status === 'success') return 'pill--success'
  if (status === 'error') return 'pill--danger'
  if (status === 'unknown') return 'pill--warn'
  return 'pill--muted'
}
</script>

<style scoped src="./sync-card.css"></style>
<style scoped src="./sync-pills.css"></style>

<style scoped>
.sync-card--remotes .card-header {
  margin-bottom: 8px;
}

.card-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.remote-stack {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.remote-row {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 12px;
  padding: 8px 10px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-popover);
  background: var(--color-surface);
  flex-wrap: wrap;
}

.remote-main {
  display: flex;
  flex-direction: column;
  gap: 6px;
  flex: 1 1 260px;
  min-width: 220px;
}

.remote-title {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.remote-origin-chip {
  font-size: 0.65rem;
}

.remote-provider {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 0.85rem;
  color: var(--color-muted);
}

.remote-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 12px;
  font-size: 0.85rem;
}

.remote-meta__item {
  display: inline-flex;
  align-items: baseline;
  gap: 6px;
}

.remote-meta__label {
  font-size: 0.7rem;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.remote-meta__value {
  font-weight: 600;
}

.remote-actions {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
}

.remote-action {
  padding: 4px 10px;
  font-size: 0.8rem;
  border-radius: var(--radius-base);
}

.pill--interactive {
  cursor: pointer;
}

.pill--interactive:hover {
  color: var(--color-accent-strong);
  border-color: color-mix(in oklab, var(--color-accent) 40%, var(--color-border));
}

.option-row {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 0.9rem;
}

.option-row--inline {
  flex-wrap: wrap;
}

.option-row__hint {
  font-size: 0.8rem;
}
</style>
