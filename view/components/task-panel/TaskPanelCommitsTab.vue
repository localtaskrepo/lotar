<template>
  <div class="task-panel__tab-panel">
    <div class="task-panel__tab-actions">
      <ReloadButton
        class="task-panel__tab-action"
        variant="ghost"
        :disabled="commitsLoading || mode !== 'edit'"
        :loading="commitsLoading"
        :label="commitsLoading ? 'Refreshing commits…' : 'Refresh commits'"
        :title="commitsLoading ? 'Refreshing commits…' : 'Refresh commits'"
        @click="$emit('refresh')"
      />
    </div>
    <template v-if="mode === 'edit'">
      <div class="task-panel__history-scroll" role="region" aria-label="Recent commits">
        <UiLoader v-if="commitsLoading && !commitHistory.length" size="sm">Loading commits…</UiLoader>
        <p v-else-if="commitsError && !commitHistory.length" class="task-panel__commits-error" role="alert">
          Couldn't load commits: {{ commitsError }}
        </p>
        <p v-else-if="!commitHistory.length" class="muted">No commits yet</p>
        <ul v-else class="task-panel__commits-list">
          <li v-for="event in commitHistory" :key="event.commit" class="task-panel__history-item">
            <div class="task-panel__history-meta">
              <span class="task-panel__history-commit">{{ formatCommit(event.commit) }}</span>
              <time>{{ formatDate(event.date) }}</time>
            </div>
            <div class="task-panel__history-message">{{ event.message }}</div>
            <div class="task-panel__history-author">{{ event.author }}</div>
          </li>
        </ul>
      </div>
    </template>
    <p v-else class="task-panel__empty-hint">Commits appear after the task is created.</p>
  </div>
</template>

<script setup lang="ts">
import ReloadButton from '../ReloadButton.vue'
import UiLoader from '../UiLoader.vue'

interface CommitEntry {
  commit: string
  author: string
  email: string
  date: string
  message: string
}

defineProps<{
  mode: 'create' | 'edit'
  commitHistory: CommitEntry[]
  commitsLoading: boolean
  commitsError: string
  formatCommit: (commit: string) => string
  formatDate: (input: string) => string
}>()

defineEmits<{ (e: 'refresh'): void }>()
</script>

<style scoped>
.task-panel__commits-list {
  list-style: none;
  padding: 0;
  margin: 0;
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.task-panel__history-author {
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted, var(--muted));
}

.task-panel__commits-error {
  margin: 0;
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-danger-strong);
}
</style>
